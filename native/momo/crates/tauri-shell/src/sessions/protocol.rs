//! The custom-scheme responses, all the shell's own: `momo-media://` (`protocol_media.rs`) and `omp-visual://`
//! (`protocol_visual.rs`), each answered by the core. Consumers receive binary chunks, never a collected full response
//! body.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use serde_json::Value;
use tokio::sync::mpsc;

#[path = "protocol_media.rs"]
mod media;
#[path = "protocol_visual.rs"]
mod visual;

static DECLARED_SCHEMES: OnceLock<Vec<String>> = OnceLock::new();
static GATEWAY_INSTALLED: AtomicBool = AtomicBool::new(false);

pub fn declare_schemes(params: &Value) -> Result<(), String> {
    let mut schemes = Vec::new();
    if let Some(declared) = params["schemes"].as_array() {
        for declaration in declared {
            let name = declaration["scheme"]
                .as_str()
                .ok_or("custom scheme has no name")?
                .to_ascii_lowercase();
            let parsed = url::Url::parse(&format!("{name}://registration.invalid/"))
                .map_err(|_| "invalid custom scheme declaration")?;
            if parsed.scheme() != name
                || matches!(
                    name.as_str(),
                    "app"
                        | "http"
                        | "https"
                        | "file"
                        | "data"
                        | "javascript"
                        | "blob"
                        | "about"
                        | "ipc"
                )
            {
                return Err("custom scheme conflicts with an engine-owned scheme".into());
            }
            if schemes.contains(&name) {
                return Err("custom scheme was declared twice".into());
            }
            schemes.push(name);
        }
    }
    if let Some(existing) = DECLARED_SCHEMES.get() {
        return if existing == &schemes {
            Ok(())
        } else {
            Err("custom schemes are already frozen for app creation".into())
        };
    }
    DECLARED_SCHEMES
        .set(schemes)
        .map_err(|_| "custom schemes already initialized".into())
}

pub fn declared_schemes() -> Result<&'static [String], String> {
    DECLARED_SCHEMES
        .get()
        .map(Vec::as_slice)
        .ok_or_else(|| "app.init has not declared custom schemes".into())
}

/// Retained by the actual gateway only after its listener and route/mapper integration are installed.
pub struct GatewayConsumer {
    _private: (),
}

pub fn install_gateway_consumer() -> Result<GatewayConsumer, String> {
    GATEWAY_INSTALLED
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .map_err(|_| "the protocol gateway consumer is already installed")?;
    Ok(GatewayConsumer { _private: () })
}

impl Drop for GatewayConsumer {
    fn drop(&mut self) {
        GATEWAY_INSTALLED.store(false, Ordering::Release);
    }
}

pub(super) fn can_handle(session: &super::policy::Session, scheme: &str) -> Result<bool, String> {
    if !declared_schemes()?
        .iter()
        .any(|name| name.eq_ignore_ascii_case(scheme))
    {
        return Ok(false);
    }
    let gateway = GATEWAY_INSTALLED.load(Ordering::Acquire);
    Ok(match &session.storage {
        super::policy::Storage::Memory => gateway,
        super::policy::Storage::App => gateway || session.native_stream,
        super::policy::Storage::Persistent(_) => session.native_stream,
        // A persistent Preview profile browses the web only; no custom scheme is served into it.
        super::policy::Storage::PreviewProfile(_) => false,
    })
}

pub struct Request {
    pub partition: String,
    pub scheme: String,
    pub url: String,
    pub method: String,
    pub headers: Vec<(String, String)>,
}

pub struct Response {
    pub status: u16,
    pub status_text: String,
    pub headers: Vec<(String, String)>,
    pub body: Body,
}

#[derive(Debug)]
pub struct Chunk {
    bytes: Vec<u8>,
}

impl Chunk {
    fn local(bytes: Vec<u8>) -> Self {
        Self { bytes }
    }
    pub fn as_slice(&self) -> &[u8] {
        &self.bytes
    }
    pub fn len(&self) -> usize {
        self.bytes.len()
    }
}

/// A response body the shell produces itself: dropping it stops the producer, whose `error` (if any) follows its last
/// chunk.
pub struct Body {
    chunks: mpsc::Receiver<Chunk>,
    error: Arc<Mutex<Option<String>>>,
}

impl Body {
    fn local(chunks: mpsc::Receiver<Chunk>, error: Arc<Mutex<Option<String>>>) -> Self {
        Self { chunks, error }
    }

    pub async fn next(&mut self) -> Option<Result<Chunk, String>> {
        match self.chunks.recv().await {
            Some(chunk) => Some(Ok(chunk)),
            None => self.error.lock().expect("protocol error").take().map(Err),
        }
    }
}

/// A scheme request of a partition that registered it, answered by its own module; any other scheme has no handler.
pub async fn open(request: Request) -> Result<Response, String> {
    if !super::handles_scheme(&request.partition, &request.scheme) {
        return Err(format!(
            "No handler for {} in {}",
            request.scheme, request.partition
        ));
    }
    if request.scheme == media::SCHEME {
        return media::open(&request).await;
    }
    if request.scheme.eq_ignore_ascii_case(visual::SCHEME) {
        return Ok(visual::open(request.url).await);
    }
    Err(format!("No handler for {}", request.scheme))
}
