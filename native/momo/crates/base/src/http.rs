//! The core's HTTP/1.1 client: one request over one TCP connection, plain or TLS, the whole answer read into memory.
//! It exists for the ai-memory server (`aimemory`), which answers JSON on loopback or, when its config names one, at
//! an `https` address elsewhere. The protocol is hyper's (`hyper::client::conn::http1`: its parser, chunked bodies,
//! interim answers) and TLS is rustls's; this file adds the address, the header check, the redirects and the bounds.
//!
//! Redirects are followed as `fetch` followed them (`redirect: "follow"`): up to 20; a 301 or 302 to a POST and a 303
//! go on as a GET without the body and its `content-type`, a 307 or 308 keeps both; the `authorization` header is
//! dropped for good at the first hop to another origin (scheme, host, port), so a token never leaves its server. A
//! certificate is checked by the platform's verifier against what the machine trusts, plus the certificates
//! `NODE_EXTRA_CA_CERTS` names, as Node's `fetch` added them.
//!
//! A request may name a proxy (`Request::proxy`, the URL `proxy.rs` picks for a check, an update or an install): an
//! `http` or `https` proxy tunnels an `https` address with `CONNECT` and takes an `http` one in absolute form, both with
//! `Basic` credentials when the proxy URL carries a user and password; a `socks5` proxy (no authentication; the name
//! resolved by the proxy) tunnels both. A loopback address never goes through it, as Chromium bypassed one. Any other
//! proxy scheme is refused before dialing (`ProxyUnsupported`, with a line on stderr), never sent direct; nothing
//! before spoke one.
//!
//! What it does not do, on purpose: connection reuse (`connection: close` on every request; a loopback connect costs
//! less than keeping a pool right), compression unless a caller asks for it (`node_fetch.rs` does, and decodes). The
//! address is read as the WHATWG URL standard reads it (`url`, as node's `fetch` did), so the path and query go out
//! normalized the same way.
//!
//! Nothing here keeps or reports what a request carried: a `Failure` names a kind, and the one text it can hold
//! (`Tls`) is rustls's account of a handshake, which ends before any header or body of the request is written.

use std::ffi::OsString;
use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::sync::{Arc, LazyLock};

use http_body_util::{BodyExt, Full, LengthLimitError, Limited};
use hyper::body::{Bytes, Incoming};
use hyper::header::{LOCATION, RETRY_AFTER};
use hyper_util::rt::TokioIo;
use rustls::ClientConfig;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use url::{Host, Position, Url};

mod decode;
mod node_fetch;
mod public;
pub use decode::{Undecoded, decode};
pub use node_fetch::node_get;
#[cfg(test)]
pub use public::fixture_request;
pub use public::{Past, public_get, public_head, public_link};

/// The longest answer kept. `fetch` had no bound; nothing the memory server answers comes near this.
pub const BODY_MAX: usize = 64 * 1024 * 1024;

/// How many redirects one request follows; the 21st fails, as in `fetch`.
const REDIRECT_MAX: usize = 20;

/// A GET, or a POST of `body` when there is one. A header's value is visible ASCII (spaces and tabs too); one that
/// could end its line is refused, never sent.
pub struct Request<'a> {
    pub url: &'a str,
    pub headers: &'a [(&'static str, &'a str)],
    pub body: Option<&'a [u8]>,
    /// The proxy every hop to a non-loopback address goes through: `http://`, `https://` or `socks5://host:port`.
    pub proxy: Option<&'a str>,
}

pub struct Response {
    pub status: u16,
    pub body: Vec<u8>,
    pub retry_after: Option<String>,
}

/// Why no answer came. It names a kind, never anything of the request.
#[derive(Debug, Clone, PartialEq)]
pub enum Failure {
    /// The URL is not `http` or `https` with a host and no credentials, or a header's value cannot be sent.
    Request,
    /// Nothing accepted the connection.
    Connect,
    /// The connection ended or the answer was not HTTP/1.x.
    Broken,
    /// The body is past its bound.
    TooLarge,
    /// No TLS connection came about: a certificate the machine does not trust or made for another name, no TLS on the
    /// other side, nothing in common. rustls's words.
    Tls(String),
    /// A redirect could not be followed: one past the 20th, or a `location` that is no `http` or `https` URL.
    Redirect,
    /// The proxy refused the tunnel, did not answer as its kind does, or ended the connection while it was made.
    Proxy,
    /// The proxy's scheme is none this client speaks.
    ProxyUnsupported,
    /// An HTTPS-only request ([`send_https`], [`open_https`]) was sent, or redirected, to a plain `http` address.
    Insecure,
}

/// The TLS settings a request uses; tests hand in their own authority.
pub type Tls = fn() -> Result<Arc<ClientConfig>, Failure>;

/// ring's cryptography, the platform's verifier with `roots` trusted beside the machine's.
fn client_config(roots: Vec<CertificateDer<'static>>) -> Result<Arc<ClientConfig>, String> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let verifier = if roots.is_empty() {
        rustls_platform_verifier::Verifier::new(provider.clone())
    } else {
        rustls_platform_verifier::Verifier::new_with_extra_roots(roots, provider.clone())
    }
    .map_err(|error| error.to_string())?;
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|error| error.to_string())?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth();
    Ok(Arc::new(config))
}

/// The certificates the file `NODE_EXTRA_CA_CERTS` names. One that cannot be read is skipped with a line on stderr,
/// as node warned and went on.
fn extra_roots(file: Option<OsString>) -> Vec<CertificateDer<'static>> {
    let Some(file) = file.filter(|file| !file.is_empty()) else {
        return Vec::new();
    };
    match CertificateDer::pem_file_iter(&file).and_then(Iterator::collect) {
        Ok(roots) => roots,
        Err(error) => {
            let file = Path::new(&file).display();
            eprintln!("ignoring extra certs from `{file}`, load failed: {error}");
            Vec::new()
        }
    }
}

/// The process's settings, made at its first `https` request.
static MACHINE_TLS: LazyLock<Result<Arc<ClientConfig>, String>> =
    LazyLock::new(|| client_config(extra_roots(std::env::var_os("NODE_EXTRA_CA_CERTS"))));

pub fn machine_tls() -> Result<Arc<ClientConfig>, Failure> {
    MACHINE_TLS.clone().map_err(Failure::Tls)
}

struct Target {
    tls: bool,
    host: Host<String>,
    port: u16,
    /// `host[:port]` as the URL spells it: the `host` header.
    authority: String,
    /// Path and query.
    path: String,
}

fn target(url: &Url) -> Result<Target, Failure> {
    let tls = match url.scheme() {
        "http" => false,
        "https" => true,
        _ => return Err(Failure::Request),
    };
    if !url.username().is_empty() || url.password().is_some() {
        return Err(Failure::Request);
    }
    Ok(Target {
        tls,
        host: url.host().ok_or(Failure::Request)?.to_owned(),
        port: url.port_or_known_default().ok_or(Failure::Request)?,
        authority: url[Position::BeforeHost..Position::AfterPort].to_owned(),
        path: url[Position::BeforePath..Position::AfterQuery].to_owned(),
    })
}

/// One open connection, plain or TLS.
trait Io: AsyncRead + AsyncWrite + Send + Unpin + 'static {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin + 'static> Io for T {}

#[derive(Clone, Copy, PartialEq)]
enum Via {
    Http,
    Https,
    Socks5,
}

/// A request's proxy, read from its URL.
struct Proxy {
    via: Via,
    host: Host<String>,
    port: u16,
    /// `Basic` credentials from the proxy URL's user and password (percent-decoded, as undici's `ProxyAgent` sent
    /// them), for an HTTP proxy's `CONNECT` or forwarded request; a SOCKS5 proxy is spoken to without them.
    authorization: Option<String>,
}

impl Proxy {
    fn parse(proxy: &str) -> Result<Proxy, Failure> {
        let url = Url::parse(proxy).map_err(|_| Failure::Request)?;
        let (via, default_port) = match url.scheme() {
            "http" => (Via::Http, 80),
            "https" => (Via::Https, 443),
            "socks5" | "socks5h" => (Via::Socks5, 1080),
            other => {
                eprintln!("proxy scheme `{other}` is not supported: the request is not sent");
                return Err(Failure::ProxyUnsupported);
            }
        };
        let authorization = (!url.username().is_empty() || url.password().is_some()).then(|| {
            use base64::Engine;
            let decoded = |text: &str| {
                percent_encoding::percent_decode_str(text)
                    .decode_utf8_lossy()
                    .into_owned()
            };
            let pair = format!(
                "{}:{}",
                decoded(url.username()),
                decoded(url.password().unwrap_or(""))
            );
            format!(
                "Basic {}",
                base64::engine::general_purpose::STANDARD.encode(pair)
            )
        });
        Ok(Proxy {
            via,
            host: url.host().ok_or(Failure::Request)?.to_owned(),
            port: url.port().unwrap_or(default_port),
            authorization,
        })
    }

    /// An HTTP proxy takes a plain `http` request whole, its target in absolute form.
    fn forwards(&self, target: &Target) -> bool {
        self.via != Via::Socks5 && !target.tls
    }
}

fn loopback(host: &Host<String>) -> bool {
    match host {
        Host::Domain(name) => name.eq_ignore_ascii_case("localhost"),
        Host::Ipv4(address) => address.is_loopback(),
        Host::Ipv6(address) => address.is_loopback(),
    }
}

async fn dial(host: &Host<String>, port: u16) -> Result<TcpStream, Failure> {
    let stream = match host {
        Host::Domain(name) => TcpStream::connect((name.as_str(), port)).await,
        Host::Ipv4(address) => TcpStream::connect((*address, port)).await,
        Host::Ipv6(address) => TcpStream::connect((*address, port)).await,
    }
    .map_err(|_| Failure::Connect)?;
    let _ = stream.set_nodelay(true);
    Ok(stream)
}

async fn secure(
    config: Arc<ClientConfig>,
    host: &Host<String>,
    stream: Box<dyn Io>,
) -> Result<Box<dyn Io>, Failure> {
    let name = match host {
        Host::Domain(name) => ServerName::try_from(name.clone()).map_err(|_| Failure::Request)?,
        Host::Ipv4(address) => ServerName::from(IpAddr::V4(*address)),
        Host::Ipv6(address) => ServerName::from(IpAddr::V6(*address)),
    };
    let stream = TlsConnector::from(config)
        .connect(name, stream)
        .await
        .map_err(|error| {
            match error
                .get_ref()
                .and_then(|inner| inner.downcast_ref::<rustls::Error>())
            {
                Some(refused) => Failure::Tls(refused.to_string()),
                None => Failure::Broken,
            }
        })?;
    Ok(Box::new(stream))
}

/// `CONNECT host:port` through an HTTP proxy, with its credentials; any answer but a 2xx is the proxy's refusal.
async fn tunnel(
    stream: &mut Box<dyn Io>,
    target: &Target,
    authorization: Option<&str>,
) -> Result<(), Failure> {
    let authority = format!("{}:{}", target.host, target.port);
    let credentials = authorization
        .map(|value| format!("proxy-authorization: {value}\r\n"))
        .unwrap_or_default();
    let ask = format!("CONNECT {authority} HTTP/1.1\r\nhost: {authority}\r\n{credentials}\r\n");
    stream
        .write_all(ask.as_bytes())
        .await
        .map_err(|_| Failure::Proxy)?;
    // Read up to the head's end, never past it: what follows is the tunnel's.
    let mut head = Vec::new();
    let mut byte = [0_u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() >= 16 * 1024 || stream.read(&mut byte).await.map_err(|_| Failure::Proxy)? == 0
        {
            return Err(Failure::Proxy);
        }
        head.push(byte[0]);
    }
    let line = String::from_utf8_lossy(&head);
    let mut words = line.split_ascii_whitespace();
    match (words.next(), words.next()) {
        (Some(version), Some(code)) if version.starts_with("HTTP/1.") && code.starts_with('2') => {
            Ok(())
        }
        _ => Err(Failure::Proxy),
    }
}

/// RFC 1928 without authentication; the proxy resolves a name itself.
async fn socks5(stream: &mut Box<dyn Io>, target: &Target) -> Result<(), Failure> {
    let broke = |_: std::io::Error| Failure::Proxy;
    stream.write_all(&[5, 1, 0]).await.map_err(broke)?;
    let mut chosen = [0_u8; 2];
    stream.read_exact(&mut chosen).await.map_err(broke)?;
    if chosen != [5, 0] {
        return Err(Failure::Proxy);
    }
    let mut ask = vec![5, 1, 0];
    match &target.host {
        Host::Domain(name) => {
            ask.push(3);
            ask.push(u8::try_from(name.len()).map_err(|_| Failure::Request)?);
            ask.extend_from_slice(name.as_bytes());
        }
        Host::Ipv4(address) => {
            ask.push(1);
            ask.extend_from_slice(&address.octets());
        }
        Host::Ipv6(address) => {
            ask.push(4);
            ask.extend_from_slice(&address.octets());
        }
    }
    ask.extend_from_slice(&target.port.to_be_bytes());
    stream.write_all(&ask).await.map_err(broke)?;
    let mut answer = [0_u8; 4];
    stream.read_exact(&mut answer).await.map_err(broke)?;
    if answer[..2] != [5, 0] {
        return Err(Failure::Proxy);
    }
    let bound = match answer[3] {
        1 => 4,
        4 => 16,
        3 => {
            let mut length = [0_u8; 1];
            stream.read_exact(&mut length).await.map_err(broke)?;
            usize::from(length[0])
        }
        _ => return Err(Failure::Proxy),
    };
    // The address and port the proxy bound: not used.
    let mut rest = vec![0_u8; bound + 2];
    stream.read_exact(&mut rest).await.map_err(broke)?;
    Ok(())
}

async fn connect(
    target: &Target,
    tls: Tls,
    addresses: Option<&[SocketAddr]>,
    proxy: Option<&Proxy>,
) -> Result<Box<dyn Io>, Failure> {
    let config = if target.tls { Some(tls()?) } else { None };
    let mut stream: Box<dyn Io> = match (addresses, proxy) {
        (Some(addresses), _) => {
            let stream = TcpStream::connect(addresses)
                .await
                .map_err(|_| Failure::Connect)?;
            let _ = stream.set_nodelay(true);
            Box::new(stream)
        }
        (None, Some(proxy)) => {
            let stream: Box<dyn Io> = Box::new(dial(&proxy.host, proxy.port).await?);
            if proxy.via == Via::Https {
                secure(tls()?, &proxy.host, stream).await?
            } else {
                stream
            }
        }
        (None, None) => Box::new(dial(&target.host, target.port).await?),
    };
    match proxy {
        Some(proxy) if proxy.forwards(target) => return Ok(stream),
        Some(proxy) if proxy.via == Via::Socks5 => socks5(&mut stream, target).await?,
        Some(proxy) => tunnel(&mut stream, target, proxy.authorization.as_deref()).await?,
        None => {}
    }
    match config {
        Some(config) => secure(config, &target.host, stream).await,
        None => Ok(stream),
    }
}

/// Sends one request to `url` and answers at its head; the body is still to be read.
async fn exchange_once(
    url: &Url,
    headers: &[(&str, &str)],
    body: Option<&[u8]>,
    tls: Tls,
    proxy: Option<&Proxy>,
) -> Result<hyper::Response<Incoming>, Failure> {
    exchange_at(url, headers, body, tls, None, proxy).await
}

async fn exchange_at(
    url: &Url,
    headers: &[(&str, &str)],
    body: Option<&[u8]>,
    tls: Tls,
    addresses: Option<&[SocketAddr]>,
    proxy: Option<&Proxy>,
) -> Result<hyper::Response<Incoming>, Failure> {
    let target = target(url)?;
    let proxy = proxy.filter(|_| addresses.is_none() && !loopback(&target.host));
    let uri = match proxy {
        Some(proxy) if proxy.forwards(&target) => &url[..Position::AfterQuery],
        _ => target.path.as_str(),
    };
    let method = if body.is_some() { "POST" } else { "GET" };
    let mut message = hyper::Request::builder()
        .method(method)
        .uri(uri)
        .header("host", target.authority.as_str())
        .header("connection", "close");
    if let Some(proxy) = proxy.filter(|proxy| proxy.forwards(&target))
        && let Some(authorization) = &proxy.authorization
    {
        message = message.header("proxy-authorization", authorization.as_str());
    }
    for (name, value) in headers {
        if !value
            .bytes()
            .all(|byte| byte == b'\t' || (0x20..0x7f).contains(&byte))
        {
            return Err(Failure::Request);
        }
        message = message.header(*name, *value);
    }
    let body = Full::new(Bytes::copy_from_slice(body.unwrap_or_default()));
    let message = message.body(body).map_err(|_| Failure::Request)?;
    let stream = connect(&target, tls, addresses, proxy).await?;
    let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(|_| Failure::Broken)?;
    // The connection's own task: it ends when the answer was read or the caller gave up on it.
    tokio::spawn(async move {
        let _ = connection.await;
    });
    sender
        .send_request(message)
        .await
        .map_err(|_| Failure::Broken)
}

/// One GET to these exact sockets, without a DNS lookup or an automatic redirect.
pub async fn get_at(
    url: &Url,
    addresses: &[SocketAddr],
) -> Result<hyper::Response<Incoming>, Failure> {
    exchange_at(
        url,
        &[("accept-encoding", "gzip, deflate")],
        None,
        machine_tls,
        Some(addresses),
        None,
    )
    .await
}

/// Where a redirect from `url` to `location` goes: an `http` or `https` URL, and only `https` when `https_only`.
fn redirect_target(url: &Url, location: &str, https_only: bool) -> Result<Url, Failure> {
    let next = url
        .join(location)
        .ok()
        .filter(|next| matches!(next.scheme(), "http" | "https"))
        .ok_or(Failure::Redirect)?;
    if https_only && next.scheme() != "https" {
        return Err(Failure::Insecure);
    }
    Ok(next)
}

/// Sends `request`, following its redirects, and answers at the last head; the body is still to be read.
async fn exchange(request: &Request<'_>, tls: Tls) -> Result<hyper::Response<Incoming>, Failure> {
    exchange_with(request, tls, false).await
}

/// [`exchange`]; with `https_only`, the first address and every redirect must be `https` (an installer's download,
/// whose digest comes from the same channel: a hop over plain HTTP could change both).
async fn exchange_with(
    request: &Request<'_>,
    tls: Tls,
    https_only: bool,
) -> Result<hyper::Response<Incoming>, Failure> {
    let proxy = request.proxy.map(Proxy::parse).transpose()?;
    let mut url = Url::parse(request.url).map_err(|_| Failure::Request)?;
    if https_only && url.scheme() != "https" {
        return Err(Failure::Insecure);
    }
    let mut headers: Vec<(&str, &str)> = request.headers.to_vec();
    let mut body = request.body;
    for _ in 0..=REDIRECT_MAX {
        let response = exchange_once(&url, &headers, body, tls, proxy.as_ref()).await?;
        let status = response.status().as_u16();
        let location = match response.headers().get(LOCATION) {
            Some(location) if matches!(status, 301 | 302 | 303 | 307 | 308) => {
                String::from_utf8_lossy(location.as_bytes()).into_owned()
            }
            _ => return Ok(response),
        };
        let next = redirect_target(&url, &location, https_only)?;
        if status < 307 {
            body = None;
            headers.retain(|(name, _)| !name.eq_ignore_ascii_case("content-type"));
        }
        if next.origin() != url.origin() {
            headers.retain(|(name, _)| !name.eq_ignore_ascii_case("authorization"));
        }
        url = next;
    }
    Err(Failure::Redirect)
}

/// `open` with the caller's TLS settings (`node_fetch.rs`: Node's roots, not the machine's).
pub async fn open_with(
    request: Request<'_>,
    tls: Tls,
) -> Result<hyper::Response<Incoming>, Failure> {
    exchange(&request, tls).await
}

async fn send_within(request: Request<'_>, body_max: usize, tls: Tls) -> Result<Response, Failure> {
    let response = exchange(&request, tls).await?;
    collect_response(response, body_max).await
}

async fn collect_response(
    response: hyper::Response<Incoming>,
    body_max: usize,
) -> Result<Response, Failure> {
    let status = response.status().as_u16();
    let retry_after = response
        .headers()
        .get(RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let body = Limited::new(response.into_body(), body_max)
        .collect()
        .await
        .map_err(|error| {
            if error.is::<LengthLimitError>() {
                Failure::TooLarge
            } else {
                Failure::Broken
            }
        })?;
    Ok(Response {
        status,
        body: body.to_bytes().to_vec(),
        retry_after,
    })
}

/// Sends `request` and reads the whole answer. The caller bounds the time (`tokio::time::timeout`), redirects
/// included; dropping the future closes the connection.
pub async fn send(request: Request<'_>) -> Result<Response, Failure> {
    send_within(request, BODY_MAX, machine_tls).await
}

/// Sends `request` and answers its status as soon as the last head arrived; the body is not read.
pub async fn status(request: Request<'_>) -> Result<u16, Failure> {
    Ok(exchange(&request, machine_tls).await?.status().as_u16())
}

/// Sends `request` and answers at the last head with the body still to be read, frame by frame (a download that
/// streams to disk). Dropping the answer closes the connection.
pub async fn open(request: Request<'_>) -> Result<hyper::Response<Incoming>, Failure> {
    exchange(&request, machine_tls).await
}

/// [`open`] over HTTPS only: a plain `http` address, first or after any redirect, fails [`Failure::Insecure`].
pub async fn open_https(request: Request<'_>) -> Result<hyper::Response<Incoming>, Failure> {
    exchange_with(&request, machine_tls, true).await
}

/// [`send`] over HTTPS only (see [`open_https`]).
pub async fn send_https(request: Request<'_>) -> Result<Response, Failure> {
    let response = exchange_with(&request, machine_tls, true).await?;
    collect_response(response, BODY_MAX).await
}

/// Sends `request` once and answers its status as soon as the head arrived; the body is not read. A redirect is an
/// answer here and is not followed: Web Push's one attempt takes a push service's 3xx as a refusal, as `https.request`
/// did (the redirect rules above are `fetch`'s).
pub async fn status_once(request: Request<'_>) -> Result<u16, Failure> {
    Ok(open_once(request).await?.status().as_u16())
}

pub async fn send_once(request: Request<'_>) -> Result<Response, Failure> {
    collect_response(open_once(request).await?, BODY_MAX).await
}

async fn open_once(request: Request<'_>) -> Result<hyper::Response<Incoming>, Failure> {
    let url = Url::parse(request.url).map_err(|_| Failure::Request)?;
    let proxy = request.proxy.map(Proxy::parse).transpose()?;
    exchange_once(
        &url,
        request.headers,
        request.body,
        machine_tls,
        proxy.as_ref(),
    )
    .await
}

/// A single GET to stock's callback server. Preserve the advertised Host, but never consult DNS or follow Location.
pub async fn loopback_get_once(url: &Url) -> Result<hyper::Response<Incoming>, Failure> {
    let port = url.port().ok_or(Failure::Request)?;
    if url.scheme() != "http" {
        return Err(Failure::Request);
    }
    let v4 = SocketAddr::from(([127, 0, 0, 1], port));
    let v6 = SocketAddr::from((std::net::Ipv6Addr::LOCALHOST, port));
    let both = [v4, v6];
    let addresses = match url.host_str() {
        Some("127.0.0.1") => std::slice::from_ref(&v4),
        Some("[::1]") => std::slice::from_ref(&v6),
        Some("localhost") => &both,
        _ => return Err(Failure::Request),
    };
    exchange_at(
        url,
        &[("accept", "*/*"), ("accept-encoding", "identity")],
        None,
        machine_tls,
        Some(addresses),
        None,
    )
    .await
}

/// What a transport failure says, with nothing of the request in it.
pub fn describe(failure: &Failure) -> String {
    match failure {
        Failure::Request => "the address cannot be fetched".to_owned(),
        Failure::Connect => "could not connect".to_owned(),
        Failure::Broken => "the connection ended".to_owned(),
        Failure::TooLarge => "the answer is too large".to_owned(),
        Failure::Tls(reason) => reason.clone(),
        Failure::Redirect => "too many redirects".to_owned(),
        Failure::Proxy => "the proxy refused or ended the connection".to_owned(),
        Failure::ProxyUnsupported => "the proxy's scheme is not supported".to_owned(),
        Failure::Insecure => "the address is not HTTPS".to_owned(),
    }
}

/// What other groups' tests use from this module's tests: built in every test shard (`build.rs`), unlike `tests`.
#[cfg(any(test, feature = "test-support"))]
pub mod test_support {
    use tokio::io::{AsyncRead, AsyncReadExt};

    /// One request's head and, by its `content-length`, its body.
    pub async fn read_request(socket: &mut (impl AsyncRead + Unpin)) -> Vec<u8> {
        let mut request = Vec::new();
        let mut chunk = [0_u8; 4096];
        loop {
            let head_end = request.windows(4).position(|window| window == b"\r\n\r\n");
            if let Some(end) = head_end {
                let head = String::from_utf8_lossy(&request[..end]).to_ascii_lowercase();
                let length = head
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length: "))
                    .map_or(0, |value| value.parse::<usize>().unwrap());
                if request.len() >= end + 4 + length {
                    return request;
                }
            }
            let read = socket.read(&mut chunk).await.unwrap();
            if read == 0 {
                return request;
            }
            request.extend_from_slice(&chunk[..read]);
        }
    }
}

/// `encodeURIComponent`.
pub fn encode_uri_component(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

#[cfg(test)]
pub mod tests {
    use super::test_support::read_request;
    use std::sync::Mutex;

    use rcgen::{
        BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer,
        KeyPair, KeyUsagePurpose,
    };
    use rustls::ServerConfig;
    use rustls::pki_types::PrivateKeyDer;
    use time::{Duration, OffsetDateTime};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::task::JoinHandle;
    use tokio_rustls::TlsAcceptor;

    use super::*;

    /// A server on 127.0.0.1 that reads one request whole, writes `answer` and closes; the handle answers the
    /// request's bytes.
    async fn canned(answer: Vec<u8>) -> (String, JoinHandle<Vec<u8>>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let url = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let served = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let request = read_request(&mut socket).await;
            let _ = socket.write_all(&answer).await;
            let _ = socket.shutdown().await;
            request
        });
        (url, served)
    }

    /// A loopback address where nothing listens and a connect is refused at once. A socket only bound to the port
    /// would keep others off it, but macOS (unlike Linux) drops a SYN to a bound socket that is not listening, so
    /// the connect waits out the TCP timeout (~75s) instead of being refused. So the port is let go, and each pick
    /// is checked to answer a refusal before it is handed out, in case another test took it meanwhile.
    fn refusing_address() -> std::net::SocketAddr {
        for _ in 0..16 {
            let address = std::net::TcpListener::bind(("127.0.0.1", 0))
                .unwrap()
                .local_addr()
                .unwrap();
            // Windows retries a refused SYN for about two seconds before it reports the refusal.
            let tried =
                std::net::TcpStream::connect_timeout(&address, std::time::Duration::from_secs(5));
            if tried.is_err_and(|error| error.kind() == std::io::ErrorKind::ConnectionRefused) {
                return address;
            }
        }
        panic!("no free loopback port refused a connect");
    }

    fn get(url: &str) -> Request<'_> {
        Request {
            url,
            headers: &[],
            body: None,
            proxy: None,
        }
    }

    async fn body_of(answer: &str) -> Result<(u16, String), Failure> {
        let (url, _served) = canned(answer.as_bytes().to_vec()).await;
        let response = send(get(&url)).await?;
        Ok((response.status, String::from_utf8(response.body).unwrap()))
    }

    /// A request as the server read it: its first line, its header lines in order of name, its body.
    fn parts(request: &[u8]) -> (String, Vec<String>, String) {
        let text = String::from_utf8(request.to_vec()).unwrap();
        let (head, body) = text.split_once("\r\n\r\n").unwrap();
        let mut lines = head.split("\r\n").map(str::to_owned);
        let first = lines.next().unwrap();
        let mut headers: Vec<String> = lines.collect();
        headers.sort();
        (first, headers, body.to_owned())
    }

    #[tokio::test]
    async fn sends_a_get_and_a_post_as_http_1_1_with_its_headers_and_body() {
        let (url, served) =
            canned(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\nok".to_vec()).await;
        let address = url.trim_start_matches("http://").to_owned();
        let response = send(Request {
            url: &format!("{url}/a%20b/../c?q=1 2#frag"),
            headers: &[("authorization", "Bearer abc"), ("accept", "text/plain")],
            body: None,
            proxy: None,
        })
        .await
        .unwrap();
        assert_eq!(
            (response.status, response.body.as_slice()),
            (200, &b"ok"[..])
        );
        assert_eq!(
            parts(&served.await.unwrap()),
            (
                "GET /c?q=1%202 HTTP/1.1".to_owned(),
                vec![
                    "accept: text/plain".to_owned(),
                    "authorization: Bearer abc".to_owned(),
                    "connection: close".to_owned(),
                    format!("host: {address}"),
                ],
                String::new()
            )
        );

        let (url, served) =
            canned(b"HTTP/1.1 201 Created\r\ncontent-length: 0\r\n\r\n".to_vec()).await;
        let address = url.trim_start_matches("http://").to_owned();
        let response = send(Request {
            url: &format!("{url}/write"),
            headers: &[("content-type", "application/json")],
            body: Some("{\"a\":\"한\"}".as_bytes()),
            proxy: None,
        })
        .await
        .unwrap();
        assert_eq!((response.status, response.body.len()), (201, 0));
        assert_eq!(
            parts(&served.await.unwrap()),
            (
                "POST /write HTTP/1.1".to_owned(),
                vec![
                    "connection: close".to_owned(),
                    "content-length: 11".to_owned(),
                    "content-type: application/json".to_owned(),
                    format!("host: {address}"),
                ],
                "{\"a\":\"한\"}".to_owned()
            )
        );
    }

    #[tokio::test]
    async fn reads_a_body_by_its_length_in_chunks_and_to_the_connection_s_end() {
        assert_eq!(
            body_of("HTTP/1.1 404 Not Found\r\nContent-Length: 5\r\n\r\nhello").await,
            Ok((404, "hello".to_owned()))
        );
        assert_eq!(
            body_of(
                "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4;ext=1\r\nWiki\r\nA\r\n pedia in \r\n0\r\nx-trailer: 1\r\n\r\n"
            )
            .await,
            Ok((200, "Wiki pedia in ".to_owned()))
        );
        assert_eq!(
            body_of("HTTP/1.0 200 OK\r\nServer: x\r\n\r\nto the end").await,
            Ok((200, "to the end".to_owned()))
        );
        // An interim answer is skipped; 204 has no body.
        assert_eq!(
            body_of(
                "HTTP/1.1 103 Early Hints\r\nlink: x\r\n\r\nHTTP/1.1 200 OK\r\ncontent-length: 1\r\n\r\n1"
            )
            .await,
            Ok((200, "1".to_owned()))
        );
        assert_eq!(
            body_of("HTTP/1.1 204 No Content\r\n\r\n").await,
            Ok((204, String::new()))
        );
    }

    #[tokio::test]
    async fn an_answer_that_is_cut_or_is_not_http_is_broken() {
        for answer in [
            "",
            "HTTP/1.1 200 OK\r\ncontent-length: 9\r\n\r\nshort",
            "HTTP/1.1 200 OK\r\ncontent-length: 2",
            "HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n5\r\nab",
            "HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\nzz\r\nab\r\n0\r\n\r\n",
            "HTTP/1.1 200 OK\r\ncontent-length: 1\r\ncontent-length: 2\r\n\r\nab",
            "HTTP/1.1 200 OK\r\ncontent-length: -1\r\n\r\n",
            "HTTP/2 200\r\n\r\n",
            "SSH-2.0-OpenSSH\r\n\r\n",
            "HTTP/1.1 2000 OK\r\n\r\n",
            "HTTP/1.1 200 OK\r\nno colon\r\n\r\n",
        ] {
            assert_eq!(body_of(answer).await, Err(Failure::Broken), "{answer:?}");
        }
    }

    #[tokio::test]
    async fn a_body_past_its_bound_is_too_large() {
        let answer = b"HTTP/1.1 200 OK\r\ncontent-length: 9\r\n\r\n123456789".to_vec();
        let (url, _served) = canned(answer.clone()).await;
        assert_eq!(
            send_within(get(&url), 8, machine_tls).await.err(),
            Some(Failure::TooLarge)
        );
        let (url, _served) = canned(answer).await;
        assert_eq!(
            send_within(get(&url), 9, machine_tls)
                .await
                .map(|kept| kept.body.len()),
            Ok(9)
        );
        let chunked = b"HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n5\r\n12345\r\n5\r\n67890\r\n0\r\n\r\n";
        let (url, _served) = canned(chunked.to_vec()).await;
        assert_eq!(
            send_within(get(&url), 9, machine_tls).await.err(),
            Some(Failure::TooLarge)
        );
    }

    #[tokio::test]
    async fn refuses_what_it_cannot_send_before_dialing() {
        for url in [
            "http://user:pass@127.0.0.1:1/x",
            "http://user@127.0.0.1:1/x",
            "ftp://127.0.0.1/x",
            "127.0.0.1:1/x",
            "",
        ] {
            assert_eq!(send(get(url)).await.err(), Some(Failure::Request), "{url}");
        }
        // A header that would end its line, or is not ASCII, is never written: nothing connects.
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let url = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        for value in ["a\r\nx-injected: 1", "a\nb", "a\0b", "tok\u{e9}n", "\u{7f}"] {
            let refused = send(Request {
                url: &url,
                headers: &[("authorization", value)],
                body: None,
                proxy: None,
            })
            .await;
            assert_eq!(refused.err(), Some(Failure::Request), "{value:?}");
        }
        tokio::select! {
            biased;
            _ = listener.accept() => panic!("a refused request connected"),
            () = std::future::ready(()) => {}
        }
    }

    #[tokio::test]
    async fn nothing_listening_is_a_failed_connect() {
        let url = format!("http://{}", refusing_address());
        assert_eq!(send(get(&url)).await.err(), Some(Failure::Connect));
        assert_eq!(status(get(&url)).await.err(), Some(Failure::Connect));
    }

    #[tokio::test]
    async fn status_answers_at_the_head_without_waiting_for_the_body() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let url = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let held = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            read_request(&mut socket).await;
            socket
                .write_all(b"HTTP/1.1 503 Service Unavailable\r\ncontent-length: 4\r\n\r\n")
                .await
                .unwrap();
            // The body never comes.
            tokio::time::sleep(std::time::Duration::from_secs(30)).await;
            drop(socket);
        });
        assert_eq!(status(get(&url)).await, Ok(503));
        held.abort();
    }

    #[tokio::test]
    async fn a_caller_that_gives_up_closes_the_connection() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let url = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let (read, was_read) = tokio::sync::oneshot::channel();
        let closed = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            read_request(&mut socket).await;
            read.send(()).unwrap();
            // No answer: this read ends only when the client's side closes.
            let mut rest = Vec::new();
            let _ = socket.read_to_end(&mut rest).await;
        });
        let asking = tokio::spawn(async move { send(get(&url)).await.map(|_| ()) });
        was_read.await.unwrap();
        asking.abort();
        closed.await.unwrap();
    }

    /// Valid from an hour ago for a day: macOS refuses a server certificate valid for more than 825 days.
    fn for_a_day(params: &mut CertificateParams) {
        let now = OffsetDateTime::now_utc();
        params.not_before = now - Duration::hours(1);
        params.not_after = now + Duration::days(1);
    }

    pub struct Authority {
        pub issuer: Issuer<'static, KeyPair>,
        pub der: CertificateDer<'static>,
        pem: String,
    }

    pub fn authority(name: &str) -> Authority {
        let key = KeyPair::generate().unwrap();
        let mut params = CertificateParams::new(Vec::<String>::new()).unwrap();
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
        params.distinguished_name.push(DnType::CommonName, name);
        for_a_day(&mut params);
        let certificate = params.self_signed(&key).unwrap();
        Authority {
            issuer: Issuer::new(params, key),
            der: certificate.der().clone(),
            pem: certificate.pem(),
        }
    }

    /// The test process's authority: the machine does not trust it, `trusting` does.
    pub static TRUSTED: LazyLock<Authority> = LazyLock::new(|| authority("Momo test CA"));

    fn trusting() -> Result<Arc<ClientConfig>, Failure> {
        static CONFIG: LazyLock<Arc<ClientConfig>> =
            LazyLock::new(|| client_config(vec![TRUSTED.der.clone()]).unwrap());
        Ok(CONFIG.clone())
    }

    /// A server's TLS settings with a certificate for `names`, signed by `issuer`.
    pub fn server_tls(issuer: &Issuer<'_, KeyPair>, names: &[&str]) -> Arc<ServerConfig> {
        let key = KeyPair::generate().unwrap();
        let names: Vec<String> = names.iter().map(|name| (*name).to_owned()).collect();
        let mut params = CertificateParams::new(names).unwrap();
        params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        for_a_day(&mut params);
        let certificate = params.signed_by(&key, issuer).unwrap();
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![certificate.der().clone()],
                PrivateKeyDer::Pkcs8(key.serialize_der().into()),
            )
            .unwrap();
        Arc::new(config)
    }

    pub type Seen = Arc<Mutex<Vec<Vec<u8>>>>;

    async fn reply(
        stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
        answer: &(dyn Fn(&str) -> String + Send + Sync),
        seen: &Seen,
    ) {
        let request = read_request(stream).await;
        let answer = answer(&String::from_utf8_lossy(&request));
        seen.lock().unwrap().push(request);
        let _ = stream.write_all(answer.as_bytes()).await;
        let _ = stream.shutdown().await;
    }

    /// A server on 127.0.0.1, TLS with `tls`, that answers each request (its text) with `answer`; answers its port and
    /// the requests it read, in order.
    pub async fn serve(
        tls: Option<Arc<ServerConfig>>,
        answer: impl Fn(&str) -> String + Send + Sync + 'static,
    ) -> (u16, Seen) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Seen::default();
        let (answer, kept) = (Arc::new(answer), seen.clone());
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let (answer, kept, tls) = (answer.clone(), kept.clone(), tls.clone());
                tokio::spawn(async move {
                    match tls {
                        None => reply(&mut socket, &*answer, &kept).await,
                        Some(config) => {
                            if let Ok(mut stream) = TlsAcceptor::from(config).accept(socket).await {
                                reply(&mut stream, &*answer, &kept).await;
                            }
                        }
                    }
                });
            }
        });
        (port, seen)
    }

    pub fn ok(body: &str) -> String {
        format!(
            "HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n{body}",
            body.len()
        )
    }

    fn moved(status: u16, location: &str) -> String {
        format!("HTTP/1.1 {status} Moved\r\nlocation: {location}\r\ncontent-length: 2\r\n\r\nno")
    }

    #[tokio::test]
    async fn speaks_tls_to_a_server_whose_authority_is_trusted() {
        let tls = server_tls(&TRUSTED.issuer, &["localhost", "127.0.0.1"]);
        let (port, seen) = serve(Some(tls), |_| ok("secure")).await;
        for host in ["127.0.0.1", "localhost"] {
            let url = format!("https://{host}:{port}/x?y=1");
            let request = Request {
                url: &url,
                headers: &[("authorization", "Bearer abc")],
                body: Some(b"{}"),
                proxy: None,
            };
            let response = send_within(request, BODY_MAX, trusting).await.unwrap();
            assert_eq!((response.status, response.body), (200, b"secure".to_vec()));
        }
        let seen = seen.lock().unwrap();
        let (first, headers, body) = parts(&seen[0]);
        assert_eq!(
            (first.as_str(), body.as_str()),
            ("POST /x?y=1 HTTP/1.1", "{}")
        );
        assert!(headers.contains(&"authorization: Bearer abc".to_owned()));
        assert!(headers.contains(&format!("host: 127.0.0.1:{port}")));
        assert_eq!(seen.len(), 2);
    }

    #[tokio::test]
    async fn a_certificate_not_trusted_or_not_for_this_host_fails_as_tls_before_the_request() {
        let other = authority("Someone else's CA");
        let names = ["localhost", "127.0.0.1"];
        let cases = [
            (server_tls(&other.issuer, &names), trusting as Tls),
            (server_tls(&TRUSTED.issuer, &["example.invalid"]), trusting),
            // The machine's own settings know nothing of the test authority.
            (server_tls(&TRUSTED.issuer, &names), machine_tls),
        ];
        for (tls, client) in cases {
            let (port, seen) = serve(Some(tls), |_| ok("never")).await;
            let url = format!("https://127.0.0.1:{port}/x");
            let request = Request {
                url: &url,
                headers: &[("authorization", "Bearer abc")],
                body: None,
                proxy: None,
            };
            match send_within(request, BODY_MAX, client).await {
                Err(Failure::Tls(said)) => {
                    assert!(said.starts_with("invalid peer certificate"), "{said}");
                }
                other => panic!("{:?}", other.map(|response| response.status)),
            }
            assert!(seen.lock().unwrap().is_empty());
        }
    }

    #[tokio::test]
    async fn a_server_that_answers_no_tls_fails_as_tls() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let url = format!(
            "https://127.0.0.1:{}/",
            listener.local_addr().unwrap().port()
        );
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let _ = socket
                .write_all(b"HTTP/1.1 400 Bad Request\r\ncontent-length: 0\r\n\r\n")
                .await;
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        });
        assert!(matches!(
            send_within(get(&url), BODY_MAX, trusting).await,
            Err(Failure::Tls(_))
        ));
    }

    #[test]
    fn trusts_the_certificates_node_extra_ca_certs_names() {
        let second = authority("Second CA");
        let file = std::env::temp_dir().join(format!("momo-http-roots-{}.pem", std::process::id()));
        std::fs::write(&file, format!("{}{}", TRUSTED.pem, second.pem)).unwrap();
        assert_eq!(
            extra_roots(Some(file.clone().into_os_string())),
            vec![TRUSTED.der.clone(), second.der]
        );
        std::fs::remove_file(&file).unwrap();
        assert_eq!(extra_roots(Some(file.into_os_string())), Vec::new());
        assert_eq!(extra_roots(Some(OsString::new())), Vec::new());
        assert_eq!(extra_roots(None), Vec::new());
    }

    /// A server that redirects as each path says: `/to/<status>` to `/end`, `/chain/<n>` through n more redirects to
    /// `/end`, `/away` to the same server under `localhost` (another origin) and on to `/back`, which comes home.
    async fn redirecting() -> (u16, Seen) {
        serve(None, |request| {
            let path = request.split(' ').nth(1).unwrap_or_default();
            let port = request
                .lines()
                .find_map(|line| line.strip_prefix("host: "))
                .and_then(|host| host.rsplit(':').next())
                .unwrap_or_default()
                .to_owned();
            if let Some(status) = path.strip_prefix("/to/") {
                return moved(status.parse().unwrap(), "/end");
            }
            if let Some(left) = path.strip_prefix("/chain/") {
                return match left.parse::<u16>().unwrap() {
                    0 => ok("end"),
                    left => moved(302, &format!("/chain/{}", left - 1)),
                };
            }
            match path {
                "/away" => moved(307, &format!("http://localhost:{port}/back")),
                "/back" => moved(308, &format!("http://127.0.0.1:{port}/end")),
                "/elsewhere" => moved(302, "ftp://127.0.0.1/end"),
                "/bare" => "HTTP/1.1 302 Found\r\ncontent-length: 4\r\n\r\nbare".to_owned(),
                _ => ok("end"),
            }
        })
        .await
    }

    fn post(url: &str) -> Request<'_> {
        Request {
            url,
            headers: &[
                ("authorization", "Bearer abc"),
                ("content-type", "application/json"),
            ],
            body: Some(b"{\"a\":1}"),
            proxy: None,
        }
    }

    #[tokio::test]
    async fn a_redirect_keeps_or_drops_the_post_as_fetch_did() {
        let (port, seen) = redirecting().await;
        for (status, method) in [
            (301, "GET"),
            (302, "GET"),
            (303, "GET"),
            (307, "POST"),
            (308, "POST"),
        ] {
            let url = format!("http://127.0.0.1:{port}/to/{status}");
            let response = send(post(&url)).await.unwrap();
            assert_eq!((response.status, response.body), (200, b"end".to_vec()));
            let (first, headers, body) = parts(seen.lock().unwrap().last().unwrap());
            assert_eq!(first, format!("{method} /end HTTP/1.1"), "{status}");
            assert!(headers.contains(&"authorization: Bearer abc".to_owned()));
            let kept = method == "POST";
            assert_eq!(body.is_empty(), !kept, "{status}");
            assert_eq!(
                headers.contains(&"content-type: application/json".to_owned()),
                kept,
                "{status}"
            );
        }
        // A GET stays one through a 303; `status` follows too.
        let url = format!("http://127.0.0.1:{port}/to/303");
        assert_eq!(status(get(&url)).await, Ok(200));
        assert!(
            parts(seen.lock().unwrap().last().unwrap())
                .0
                .starts_with("GET /end ")
        );
    }

    #[tokio::test]
    async fn the_token_never_follows_a_redirect_to_another_origin() {
        let (port, seen) = redirecting().await;
        let url = format!("http://127.0.0.1:{port}/away");
        let response = send(post(&url)).await.unwrap();
        assert_eq!(response.status, 200);
        let hops: Vec<(String, bool)> = seen
            .lock()
            .unwrap()
            .iter()
            .map(|request| {
                let (first, headers, _) = parts(request);
                let token = headers.contains(&"authorization: Bearer abc".to_owned());
                (first, token)
            })
            .collect();
        assert_eq!(
            hops,
            [
                ("POST /away HTTP/1.1".to_owned(), true),
                ("POST /back HTTP/1.1".to_owned(), false),
                // Home again, still without it: it was dropped for good.
                ("POST /end HTTP/1.1".to_owned(), false),
            ]
        );
    }

    #[tokio::test]
    async fn twenty_redirects_are_followed_and_the_twenty_first_fails() {
        let (port, seen) = redirecting().await;
        let twenty = format!("http://127.0.0.1:{port}/chain/20");
        assert_eq!(
            send(get(&twenty)).await.map(|response| response.status),
            Ok(200)
        );
        assert_eq!(seen.lock().unwrap().len(), 21);
        let past = format!("http://127.0.0.1:{port}/chain/21");
        assert_eq!(send(get(&past)).await.err(), Some(Failure::Redirect));
        assert_eq!(status(get(&past)).await.err(), Some(Failure::Redirect));
    }

    #[test]
    fn an_https_only_request_follows_no_redirect_to_plain_http() {
        let from = Url::parse("https://downloads.example/latest").unwrap();
        assert_eq!(
            redirect_target(&from, "http://cdn.example/claude", true).err(),
            Some(Failure::Insecure)
        );
        assert_eq!(
            redirect_target(&from, "//cdn.example/claude", true).map(|u| u.to_string()),
            Ok("https://cdn.example/claude".to_owned())
        );
        assert_eq!(
            redirect_target(&from, "https://cdn.example/claude", true).map(|u| u.to_string()),
            Ok("https://cdn.example/claude".to_owned())
        );
        // Everything else keeps following plain HTTP as fetch does.
        assert!(redirect_target(&from, "http://cdn.example/claude", false).is_ok());
    }

    #[tokio::test]
    async fn an_https_only_request_to_plain_http_is_refused_before_it_is_sent() {
        let (port, seen) = redirecting().await;
        let plain = format!("http://127.0.0.1:{port}/chain/1");
        assert_eq!(send_https(get(&plain)).await.err(), Some(Failure::Insecure));
        assert_eq!(open_https(get(&plain)).await.err(), Some(Failure::Insecure));
        assert!(seen.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_redirect_without_a_location_is_the_answer_and_one_to_another_scheme_fails() {
        let (port, _) = redirecting().await;
        let bare = format!("http://127.0.0.1:{port}/bare");
        let response = send(get(&bare)).await.unwrap();
        assert_eq!((response.status, response.body), (302, b"bare".to_vec()));
        let elsewhere = format!("http://127.0.0.1:{port}/elsewhere");
        assert_eq!(send(get(&elsewhere)).await.err(), Some(Failure::Redirect));
    }

    /// A stand-in proxy on 127.0.0.1. An HTTP proxy answers `CONNECT` with `connect_answer` and, on a 2xx, pipes the
    /// tunnel to `upstream`; a request in absolute form it answers itself. A SOCKS5 proxy pipes every tunnel to
    /// `upstream`. Each connection's head (`CONNECT …`, `GET http://…`) or `SOCKS5 host:port` is kept.
    async fn stand_in(socks: bool, connect_answer: &'static str, upstream: u16) -> (String, Seen) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Seen::default();
        let kept = seen.clone();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let kept = kept.clone();
                tokio::spawn(async move {
                    if socks {
                        let mut greeting = [0_u8; 3];
                        socket.read_exact(&mut greeting).await.unwrap();
                        socket.write_all(&[5, 0]).await.unwrap();
                        let mut head = [0_u8; 5];
                        socket.read_exact(&mut head).await.unwrap();
                        assert_eq!(
                            (head[3], &head[..3]),
                            (3, &[5_u8, 1, 0][..]),
                            "a name, resolved here"
                        );
                        let mut name = vec![0_u8; usize::from(head[4]) + 2];
                        socket.read_exact(&mut name).await.unwrap();
                        let port = u16::from_be_bytes([name[name.len() - 2], name[name.len() - 1]]);
                        let host = String::from_utf8_lossy(&name[..name.len() - 2]).into_owned();
                        kept.lock()
                            .unwrap()
                            .push(format!("SOCKS5 {host}:{port}").into_bytes());
                        socket
                            .write_all(&[5, 0, 0, 1, 127, 0, 0, 1, 0, 0])
                            .await
                            .unwrap();
                    } else {
                        let request = read_request(&mut socket).await;
                        let line = String::from_utf8_lossy(&request)
                            .lines()
                            .next()
                            .unwrap_or_default()
                            .to_owned();
                        kept.lock().unwrap().push(request.clone());
                        if !line.starts_with("CONNECT ") {
                            let _ = socket.write_all(ok("forwarded").as_bytes()).await;
                            return;
                        }
                        socket.write_all(connect_answer.as_bytes()).await.unwrap();
                        if !connect_answer.starts_with("HTTP/1.1 2") {
                            return;
                        }
                    }
                    let mut far = TcpStream::connect(("127.0.0.1", upstream)).await.unwrap();
                    let _ = tokio::io::copy_bidirectional(&mut socket, &mut far).await;
                });
            }
        });
        let scheme = if socks { "socks5" } else { "http" };
        (format!("{scheme}://127.0.0.1:{port}"), seen)
    }

    fn lines(seen: &Seen) -> Vec<String> {
        seen.lock()
            .unwrap()
            .iter()
            .map(|bytes| {
                String::from_utf8_lossy(bytes)
                    .lines()
                    .next()
                    .unwrap_or_default()
                    .to_owned()
            })
            .collect()
    }

    fn via<'a>(url: &'a str, proxy: &'a str) -> Request<'a> {
        Request {
            url,
            headers: &[],
            body: None,
            proxy: Some(proxy),
        }
    }

    const ESTABLISHED: &str = "HTTP/1.1 200 Connection established\r\n\r\n";

    #[tokio::test]
    async fn an_https_address_goes_through_an_http_proxy_s_tunnel_and_is_checked_end_to_end() {
        let tls = server_tls(&TRUSTED.issuer, &["upstream.test"]);
        let (upstream, served) = serve(Some(tls), |_| ok("through")).await;
        let (proxy, asked) = stand_in(false, ESTABLISHED, upstream).await;
        let response = send_within(
            via("https://upstream.test/x?y=1", &proxy),
            BODY_MAX,
            trusting,
        )
        .await
        .unwrap();
        assert_eq!((response.status, response.body), (200, b"through".to_vec()));
        assert_eq!(lines(&asked), ["CONNECT upstream.test:443 HTTP/1.1"]);
        assert_eq!(lines(&served), ["GET /x?y=1 HTTP/1.1"]);
        // A certificate the machine does not trust still fails inside the tunnel.
        assert!(matches!(
            send_within(
                via("https://upstream.test/x", &proxy),
                BODY_MAX,
                machine_tls
            )
            .await,
            Err(Failure::Tls(_))
        ));
    }

    #[tokio::test]
    async fn an_http_address_goes_to_an_http_proxy_in_absolute_form() {
        let (proxy, asked) = stand_in(false, ESTABLISHED, 1).await;
        let response = send(via("http://upstream.test:8080/a?b=1#frag", &proxy))
            .await
            .unwrap();
        assert_eq!(
            (response.status, response.body),
            (200, b"forwarded".to_vec())
        );
        assert_eq!(
            lines(&asked),
            ["GET http://upstream.test:8080/a?b=1 HTTP/1.1"]
        );
    }

    #[tokio::test]
    async fn a_proxy_url_s_credentials_go_as_basic_on_a_connect_and_on_a_forward() {
        use base64::Engine;
        let tls = server_tls(&TRUSTED.issuer, &["upstream.test"]);
        let (upstream, _) = serve(Some(tls), |_| ok("through")).await;
        let (proxy, asked) = stand_in(false, ESTABLISHED, upstream).await;
        let with = proxy.replace("http://", "http://us%40er:p%3Ass@");
        send_within(via("https://upstream.test/x", &with), BODY_MAX, trusting)
            .await
            .unwrap();
        send(via("http://upstream.test/y", &with)).await.unwrap();
        send(via("http://upstream.test/z", &proxy)).await.unwrap();
        let basic = base64::engine::general_purpose::STANDARD.encode("us@er:p:ss");
        let heads: Vec<String> = asked
            .lock()
            .unwrap()
            .iter()
            .map(|head| String::from_utf8_lossy(head).into_owned())
            .collect();
        assert_eq!(heads.len(), 3);
        for head in &heads[..2] {
            assert!(
                head.to_ascii_lowercase().contains(&format!(
                    "proxy-authorization: basic {}\r\n",
                    basic.to_ascii_lowercase()
                )),
                "{head}"
            );
        }
        assert!(
            !heads[2]
                .to_ascii_lowercase()
                .contains("proxy-authorization"),
            "{}",
            heads[2]
        );
    }

    #[tokio::test]
    async fn a_socks5_proxy_tunnels_both_schemes_and_resolves_the_name_itself() {
        let (plain, plain_served) = serve(None, |_| ok("plain")).await;
        let (proxy, asked) = stand_in(true, "", plain).await;
        let response = send(via("http://upstream.test/p", &proxy)).await.unwrap();
        assert_eq!(response.body, b"plain");
        assert_eq!(lines(&plain_served), ["GET /p HTTP/1.1"]);

        let tls = server_tls(&TRUSTED.issuer, &["upstream.test"]);
        let (secure, secure_served) = serve(Some(tls), |_| ok("secure")).await;
        let (proxy, asked_secure) = stand_in(true, "", secure).await;
        let response = send_within(via("https://upstream.test/s", &proxy), BODY_MAX, trusting)
            .await
            .unwrap();
        assert_eq!(response.body, b"secure");
        assert_eq!(lines(&secure_served), ["GET /s HTTP/1.1"]);
        assert_eq!(lines(&asked), ["SOCKS5 upstream.test:80"]);
        assert_eq!(lines(&asked_secure), ["SOCKS5 upstream.test:443"]);
    }

    #[tokio::test]
    async fn a_refused_tunnel_is_the_proxy_s_failure_and_never_goes_direct() {
        let refusal = "HTTP/1.1 407 Proxy Authentication Required\r\ncontent-length: 0\r\n\r\n";
        let (proxy, asked) = stand_in(false, refusal, 1).await;
        assert_eq!(
            send_within(via("https://upstream.test/x", &proxy), BODY_MAX, trusting)
                .await
                .err(),
            Some(Failure::Proxy)
        );
        assert_eq!(lines(&asked), ["CONNECT upstream.test:443 HTTP/1.1"]);
        // A proxy that is not there is no connection, not a direct one.
        let gone = format!("http://{}", refusing_address());
        assert_eq!(
            send(via("http://upstream.test/x", &gone)).await.err(),
            Some(Failure::Connect)
        );
    }

    #[tokio::test]
    async fn a_proxy_scheme_nothing_spoke_is_refused_before_dialing() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        for scheme in ["socks4", "socks4a", "ftp", "quic"] {
            let proxy = format!("{scheme}://127.0.0.1:{port}");
            assert_eq!(
                send(via("https://upstream.test/x", &proxy)).await.err(),
                Some(Failure::ProxyUnsupported),
                "{scheme}"
            );
        }
        tokio::select! {
            biased;
            _ = listener.accept() => panic!("a refused proxy was dialed"),
            () = std::future::ready(()) => {}
        }
    }

    #[tokio::test]
    async fn a_loopback_address_never_goes_through_the_proxy() {
        let (port, served) = serve(None, |_| ok("home")).await;
        let unused = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let proxy = format!("http://127.0.0.1:{}", unused.local_addr().unwrap().port());
        for host in ["127.0.0.1", "localhost"] {
            let url = format!("http://{host}:{port}/here");
            assert_eq!(send(via(&url, &proxy)).await.unwrap().body, b"home");
        }
        assert_eq!(lines(&served).len(), 2);
        tokio::select! {
            biased;
            _ = unused.accept() => panic!("a loopback request went through the proxy"),
            () = std::future::ready(()) => {}
        }
    }
}
