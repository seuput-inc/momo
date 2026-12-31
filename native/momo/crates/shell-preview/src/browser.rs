use std::path::PathBuf;
use std::pin::Pin;
use std::process::ExitStatus;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};
use tokio::sync::{Mutex, broadcast};
use tokio::task::JoinHandle;

use crate::initialization::Initializations;
use crate::request::Requests;
use crate::transport::{Storage, Transport};
use crate::{Error, Event, PageInitializer, RequestDisposition, RequestHandler, Result};

pub struct LaunchConfig {
    /// An absolute executable selected by trusted packaging, never a page-supplied path.
    pub executable: PathBuf,
    /// The application's private disposable Preview storage root, not a user's browser profile.
    pub profile_root: PathBuf,
    pub command_timeout: Duration,
}

impl LaunchConfig {
    /// How long one CDP command may take: the app's Preview and every test of a real Chromium use this one deadline,
    /// so a check never fails on a wait the shipped Preview tolerates (a first browser context once took over 10 s on a
    /// release runner whose ordinary first takes under 0.2 s; release 45736653201, probes 45739807347…45739830850).
    pub const COMMAND_TIMEOUT: Duration = Duration::from_secs(30);
}

pub struct Navigation {
    pub session_id: String,
    pub frame_id: String,
    /// Fetch's requestId identifies this pause, including the particular hop of a redirect.
    pub request_id: String,
    pub url: String,
}

/// A server's HTTP authentication challenge to a page's request (`Fetch.authRequired`, source `Server`).
pub struct AuthChallenge {
    pub session_id: String,
    pub url: String,
    pub origin: String,
    pub scheme: String,
    pub realm: String,
}

/// What the person typed for one challenge; used once and never kept.
pub struct Credentials {
    pub username: String,
    pub password: String,
}

/// Adapts the host's existing navigation authorization. No allow-list is stored in the browser service.
pub trait NavigationHandler: Send + Sync {
    fn allow(&self, navigation: Navigation) -> Pin<Box<dyn Future<Output = bool> + Send>>;

    /// Diagnostic only. An expired decision always aborts the intercepted request.
    fn navigation_expired(&self, _session: &str, _request: &str) {}

    /// Asks the person for a server's credentials; `None` cancels the challenge (the page shows the server's 401).
    fn authenticate(
        &self,
        _challenge: AuthChallenge,
    ) -> Pin<Box<dyn Future<Output = Option<Credentials>> + Send>> {
        Box::pin(async { None })
    }
}

/// How long a page's request waits for the person's answer to a server's sign-in.
const AUTH_WAIT: Duration = Duration::from_secs(300);

#[derive(Debug, Clone, Copy)]
pub struct Viewport {
    pub width: u32,
    pub height: u32,
    pub device_scale_factor: f64,
}

impl Viewport {
    fn params(self) -> Result<Value> {
        if self.width == 0
            || self.height == 0
            || self.width > 16384
            || self.height > 16384
            || !self.device_scale_factor.is_finite()
            || !(0.25..=8.0).contains(&self.device_scale_factor)
        {
            return Err(Error::new("invalid", "Invalid Preview viewport"));
        }
        Ok(json!({"width":self.width,"height":self.height,
            "deviceScaleFactor":self.device_scale_factor,"mobile":false}))
    }
}

#[derive(Debug)]
pub struct Partition {
    pub context_id: String,
}

pub struct Browser {
    transport: Transport,
    profile: PathBuf,
    storage: Storage,
    /// A persistent profile's own default BrowserContext: the only context that keeps what it stores on disk.
    default_context: std::sync::OnceLock<String>,
    policy: Mutex<Option<JoinHandle<()>>>,
    shutdown: Mutex<()>,
    cleaned: AtomicBool,
    initializations: Arc<Initializations>,
}

/// Owns one actual Chromium target. The caller owns native wc/view IDs and access checks.
pub struct Page {
    pub target_id: String,
    pub session_id: String,
    transport: Transport,
    closed: AtomicBool,
    closing: Mutex<()>,
    /// Device pixels per DIP of the page's own view, measured before any emulation (the view a screencast captures).
    view_scale: f64,
    /// Bits of the `f64` factor `resize_framed` emulates on top of the layout.
    emulation_scale: AtomicU64,
}

static PROFILE_ID: AtomicU64 = AtomicU64::new(1);

impl Browser {
    pub async fn launch(config: LaunchConfig) -> Result<Self> {
        Self::launch_inner(config, Storage::Disposable, None, None, None, None).await
    }

    /// The person completes sign-in here. The host keeps this browser out of
    /// its shared target table, renderer streams and debugger relay.
    pub async fn launch_private_window(
        config: LaunchConfig,
        handler: Arc<dyn NavigationHandler>,
    ) -> Result<Self> {
        Self::launch_inner(
            config,
            Storage::PrivateWindow,
            None,
            Some(handler),
            None,
            None,
        )
        .await
    }

    pub async fn launch_with_navigation(
        config: LaunchConfig,
        handler: Arc<dyn NavigationHandler>,
    ) -> Result<Self> {
        Self::launch_inner(config, Storage::Disposable, None, Some(handler), None, None).await
    }

    pub async fn launch_with_hooks(
        config: LaunchConfig,
        navigation: Arc<dyn NavigationHandler>,
        initializer: Arc<dyn PageInitializer>,
    ) -> Result<Self> {
        Self::launch_inner(
            config,
            Storage::Disposable,
            None,
            Some(navigation),
            Some(initializer),
            None,
        )
        .await
    }

    pub async fn launch_with_request_handler(
        config: LaunchConfig,
        navigation: Arc<dyn NavigationHandler>,
        initializer: Arc<dyn PageInitializer>,
        requests: Arc<dyn RequestHandler>,
    ) -> Result<Self> {
        Self::launch_inner(
            config,
            Storage::Disposable,
            None,
            Some(navigation),
            Some(initializer),
            Some(requests),
        )
        .await
    }

    /// One opt-in persistent Preview profile's own browser. `directory` (a `profiles::Store` profile's browser folder,
    /// which no shutdown or drop removes) is its user-data directory; its pages live in its default BrowserContext,
    /// and only such a browser may load the person's unpacked extensions. `config.profile_root` is not used.
    pub async fn launch_persistent(
        config: LaunchConfig,
        directory: PathBuf,
        navigation: Arc<dyn NavigationHandler>,
        initializer: Arc<dyn PageInitializer>,
    ) -> Result<Self> {
        Self::launch_inner(
            config,
            Storage::Persistent,
            Some(directory),
            Some(navigation),
            Some(initializer),
            None,
        )
        .await
    }

    async fn launch_inner(
        config: LaunchConfig,
        storage: Storage,
        persistent: Option<PathBuf>,
        handler: Option<Arc<dyn NavigationHandler>>,
        initializer: Option<Arc<dyn PageInitializer>>,
        requests: Option<Arc<dyn RequestHandler>>,
    ) -> Result<Self> {
        if !config.executable.is_absolute()
            || !config.profile_root.is_absolute()
            || (storage == Storage::Persistent) != persistent.is_some()
            || persistent.as_ref().is_some_and(|dir| !dir.is_absolute())
            || config.command_timeout.is_zero()
            || config.command_timeout > Duration::from_secs(120)
        {
            return Err(Error::new(
                "invalid",
                "Preview requires trusted absolute paths and a bounded timeout",
            ));
        }
        let executable = tokio::fs::canonicalize(&config.executable).await?;
        if !tokio::fs::metadata(&executable).await?.is_file() {
            return Err(Error::new("invalid", "Preview executable is not a file"));
        }
        let profile = match persistent {
            Some(directory) => {
                // The store made it; a link here could send the profile's cookies anywhere.
                let meta = tokio::fs::symlink_metadata(&directory).await?;
                if !meta.is_dir() || crate::profiles::is_link(&meta) {
                    return Err(Error::new(
                        "invalid",
                        "a persistent Preview profile must be a real folder",
                    ));
                }
                directory
            }
            None => {
                tokio::fs::create_dir_all(&config.profile_root).await?;
                disposable_profile(&config.profile_root)?
            }
        };
        let transport =
            match Transport::launch(&executable, &profile, storage, config.command_timeout).await {
                Ok(transport) => transport,
                Err(error) => {
                    if storage != Storage::Persistent {
                        let _ = tokio::fs::remove_dir_all(&profile).await;
                    }
                    return Err(error);
                }
            };
        let events = transport.subscribe_policy();
        let initializations = Arc::new(Initializations::new(initializer, config.command_timeout));
        let requests =
            requests.map(|handler| Arc::new(Requests::new(handler, config.command_timeout)));
        let policy = tokio::spawn(enforce_policy(
            transport.clone(),
            events,
            handler,
            initializations.clone(),
            requests,
        ));
        let browser = Self {
            transport,
            profile,
            storage,
            default_context: std::sync::OnceLock::new(),
            policy: Mutex::new(Some(policy)),
            shutdown: Mutex::new(()),
            // A persistent profile's folder belongs to its store: this browser never removes it.
            cleaned: AtomicBool::new(storage == Storage::Persistent),
            initializations,
        };
        let initialized = browser.command("Browser.getVersion", json!({}), None).await;
        if let Err(error) = initialized {
            let _ = browser.shutdown().await;
            return Err(error);
        }
        if storage == Storage::Persistent
            && let Err(error) = browser.adopt_default_context().await
        {
            let _ = browser.shutdown().await;
            return Err(error);
        }
        if let Err(error) = browser
            .command("Target.setAutoAttach", auto_attach(), None)
            .await
        {
            let _ = browser.shutdown().await;
            return Err(error);
        }
        Ok(browser)
    }

    /// Learns a persistent profile's default BrowserContext (CDP names it only on a target) before any page is
    /// attached, and gives it the deny-all permissions and downloads every Preview context has.
    async fn adopt_default_context(&self) -> Result<()> {
        let target = self
            .command("Target.createTarget", json!({"url":"about:blank"}), None)
            .await?;
        let target_id = string_field(&target, "targetId")?;
        let info = self
            .command("Target.getTargetInfo", json!({"targetId":target_id}), None)
            .await;
        let closed = self
            .command("Target.closeTarget", json!({"targetId":target_id}), None)
            .await;
        let context = info?
            .pointer("/targetInfo/browserContextId")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .map(str::to_owned)
            .ok_or_else(|| Error::new("cdp", "Chromium named no default BrowserContext"))?;
        closed?;
        self.command("Browser.grantPermissions", json!({"permissions":[]}), None)
            .await?;
        self.command(
            "Browser.setDownloadBehavior",
            json!({"behavior":"deny","eventsEnabled":true}),
            None,
        )
        .await?;
        let _ = self.default_context.set(context);
        Ok(())
    }

    /// The context a persistent profile's pages live in; `None` for the disposable Preview browser.
    pub fn default_partition(&self) -> Option<Partition> {
        self.default_context.get().map(|context_id| Partition {
            context_id: context_id.clone(),
        })
    }

    /// Whether this browser keeps an opt-in persistent profile.
    pub fn is_persistent(&self) -> bool {
        self.storage == Storage::Persistent
    }

    /// Whether the browser process still runs and its pipe has not failed.
    pub fn is_alive(&self) -> bool {
        self.transport.is_alive()
    }

    /// Loads one validated unpacked extension (a `profiles::Store` copy inside this profile) and answers its id.
    pub async fn load_extension(&self, path: &std::path::Path) -> Result<String> {
        self.extensions_allowed()?;
        let path = path
            .to_str()
            .ok_or_else(|| Error::new("invalid", "extension path is not UTF-8"))?;
        let loaded = self
            .command_settled("Extensions.loadUnpacked", json!({"path":path}), None)
            .await?;
        string_field(&loaded, "id")
    }

    /// Removes an extension from this profile's browser at once (`Extensions.uninstall`).
    pub async fn uninstall_extension(&self, id: &str) -> Result<()> {
        self.extensions_allowed()?;
        self.command_settled("Extensions.uninstall", json!({"id":id}), None)
            .await?;
        Ok(())
    }

    fn extensions_allowed(&self) -> Result<()> {
        if self.storage == Storage::Persistent {
            Ok(())
        } else {
            Err(Error::new(
                "denied",
                "only a persistent Preview profile runs extensions",
            ))
        }
    }

    pub fn pid(&self) -> u32 {
        self.transport.pid()
    }

    pub fn subscribe(&self) -> crate::EventReceiver {
        self.transport.subscribe()
    }

    /// Trusted host-only CDP. Session IDs are the browser's actual IDs; authorization remains with the host.
    pub async fn command(
        &self,
        method: &str,
        params: Value,
        session: Option<&str>,
    ) -> Result<Value> {
        self.transport.request(method, params, session).await
    }

    /// Queues a trusted command before returning; only the reply is awaited afterwards.
    pub fn submit_command(
        &self,
        method: &str,
        params: Value,
        session: Option<&str>,
    ) -> Result<crate::CommandReply> {
        self.transport.submit(method, params, session)
    }

    /// `submit_command` for a host mutation: the reply waits for Chromium's answer or connection loss, never the read
    /// deadline.
    pub fn submit_command_settled(
        &self,
        method: &str,
        params: Value,
        session: Option<&str>,
    ) -> Result<crate::CommandReply> {
        self.transport.submit_settled(method, params, session)
    }

    /// Host mutations settle on the actual CDP answer or connection loss, not the read deadline.
    pub async fn command_settled(
        &self,
        method: &str,
        params: Value,
        session: Option<&str>,
    ) -> Result<Value> {
        self.transport
            .request_settled(method, params, session)
            .await
    }

    pub async fn create_partition(&self) -> Result<Partition> {
        let mut transaction = Creation::new(&self.transport);
        let context = self
            .command(
                "Target.createBrowserContext",
                json!({"disposeOnDetach":true}),
                None,
            )
            .await?;
        let context_id = string_field(&context, "browserContextId")?;
        self.command(
            "Browser.grantPermissions",
            json!({"browserContextId":context_id,"permissions":[]}),
            None,
        )
        .await?;
        self.command(
            "Browser.setDownloadBehavior",
            json!({"browserContextId":context_id,
            "behavior":"deny","eventsEnabled":true}),
            None,
        )
        .await?;
        transaction.commit();
        Ok(Partition { context_id })
    }

    pub async fn close_partition(&self, partition: &Partition) -> Result<()> {
        self.command(
            "Target.disposeBrowserContext",
            json!({"browserContextId":partition.context_id}),
            None,
        )
        .await?;
        Ok(())
    }

    pub async fn create_page(&self, partition: &Partition, viewport: Viewport) -> Result<Page> {
        let metrics = viewport.params()?;
        let mut transaction = Creation::new(&self.transport);
        // A persistent profile's default context has no id CDP accepts back: its pages are made without one.
        let params = if self.default_context.get() == Some(&partition.context_id) {
            json!({"url":"about:blank"})
        } else {
            json!({"url":"about:blank","browserContextId":partition.context_id})
        };
        let target = self
            .command("Target.createTarget", params, None)
            .await
            .map_err(|error| {
                Error::new(
                    error.code,
                    format!("Page target creation: {}", error.message),
                )
            })?;
        let target_id = string_field(&target, "targetId")?;
        let attached = self
            .initializations
            .wait(&target_id)
            .await
            .map_err(|error| {
                Error::new(
                    error.code,
                    format!("Page initialization: {}", error.message),
                )
            })?;
        let mut page = Page {
            target_id,
            session_id: attached.session_id,
            transport: attached.transport,
            closed: AtomicBool::new(false),
            closing: Mutex::new(()),
            view_scale: 1.0,
            emulation_scale: AtomicU64::new(1.0_f64.to_bits()),
        };
        // Before the first override: the page still reports its own view's scale.
        page.view_scale = page
            .evaluate("window.devicePixelRatio", false)
            .await
            .map_err(|error| Error::new(error.code, format!("Page view scale: {}", error.message)))?
            .as_f64()
            .filter(|scale| scale.is_finite() && (0.25..=8.0).contains(scale))
            .ok_or_else(|| Error::new("cdp", "Chromium reported no usable view scale"))?;
        page.command("Emulation.setDeviceMetricsOverride", metrics)
            .await
            .map_err(|error| {
                Error::new(
                    error.code,
                    format!("Page viewport setup: {}", error.message),
                )
            })?;
        transaction.commit();
        Ok(page)
    }

    /// Chromium's own DevTools for `inspected`, as a page of its own (`Target.openDevTools`): the frontend target lives
    /// in the inspected page's BrowserContext and inspects that one page only. Chromium ends it with the inspected page.
    pub async fn open_devtools(&self, inspected: &Page, viewport: Viewport) -> Result<Page> {
        adopt_devtools(&self.transport, &inspected.target_id, viewport).await
    }

    /// Returns only after the exact browser process exited and the owned profile was removed.
    pub async fn shutdown(&self) -> Result<ExitStatus> {
        let _hold = self.shutdown.lock().await;
        let status = self.transport.shutdown().await?;
        if let Some(policy) = self.policy.lock().await.take() {
            policy.abort();
            let _ = policy.await;
        }
        if !self.cleaned.load(Ordering::Acquire) {
            match tokio::fs::remove_dir_all(&self.profile).await {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
            self.cleaned.store(true, Ordering::Release);
        }
        Ok(status)
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        if let Some(policy) = self.policy.get_mut().take() {
            policy.abort();
        }
        if self.cleaned.load(Ordering::Acquire) {
            return;
        }
        let transport = self.transport.clone();
        let profile = self.profile.clone();
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                if transport.shutdown().await.is_ok() {
                    let _ = tokio::fs::remove_dir_all(profile).await;
                }
            });
        }
    }
}

impl Page {
    pub async fn command(&self, method: &str, params: Value) -> Result<Value> {
        if self.closed.load(Ordering::Acquire) {
            return Err(Error::new("gone", "Preview page is closed"));
        }
        self.transport
            .request(method, params, Some(&self.session_id))
            .await
    }

    /// Queues a trusted command now; the returned reply is awaited later without reordering later submissions.
    pub fn submit_command(&self, method: &str, params: Value) -> Result<crate::CommandReply> {
        if self.closed.load(Ordering::Acquire) {
            return Err(Error::new("gone", "Preview page is closed"));
        }
        self.transport
            .submit(method, params, Some(&self.session_id))
    }

    pub async fn command_settled(&self, method: &str, params: Value) -> Result<Value> {
        if self.closed.load(Ordering::Acquire) {
            return Err(Error::new("gone", "Preview page is closed"));
        }
        self.transport
            .request_settled(method, params, Some(&self.session_id))
            .await
    }

    /// Queues `Page.navigate` and returns its reply unawaited. Chromium answers only once the navigation commits or
    /// fails, so a host that keeps serving `Page.stopLoading` and later loads must not wait for it in line.
    pub fn submit_navigation(&self, url: &str) -> Result<crate::CommandReply> {
        if !web_url(url) {
            return Err(Error::new(
                "denied",
                "Preview navigation requires HTTP or HTTPS",
            ));
        }
        if self.closed.load(Ordering::Acquire) {
            return Err(Error::new("gone", "Preview page is closed"));
        }
        self.transport
            .submit_settled("Page.navigate", json!({"url":url}), Some(&self.session_id))
    }

    pub async fn navigate(&self, url: &str) -> Result<Value> {
        let result = self.submit_navigation(url)?.receive().await?;
        if let Some(error) = result.get("errorText").and_then(Value::as_str) {
            return Err(Error::new("navigation", error));
        }
        Ok(result)
    }

    pub async fn evaluate(&self, expression: &str, user_gesture: bool) -> Result<Value> {
        let result = self
            .command(
                "Runtime.evaluate",
                json!({"expression":expression,
            "awaitPromise":true,"returnByValue":true,"userGesture":user_gesture}),
            )
            .await?;
        evaluated(result)
    }

    pub async fn isolated_world(&self, name: &str) -> Result<i64> {
        let tree = self
            .transport
            .request("Page.getFrameTree", json!({}), Some(&self.session_id))
            .await?;
        let frame = tree
            .pointer("/frameTree/frame/id")
            .and_then(Value::as_str)
            .ok_or_else(|| Error::new("cdp", "Chromium returned no root frame"))?;
        let world = self
            .transport
            .request(
                "Page.createIsolatedWorld",
                json!({"frameId":frame,
            "worldName":name,"grantUniveralAccess":false}),
                Some(&self.session_id),
            )
            .await?;
        world
            .get("executionContextId")
            .and_then(Value::as_i64)
            .ok_or_else(|| Error::new("cdp", "Chromium returned no isolated world"))
    }

    pub async fn resize(&self, viewport: Viewport) -> Result<()> {
        self.command_settled("Emulation.setDeviceMetricsOverride", viewport.params()?)
            .await?;
        self.emulation_scale
            .store(1.0_f64.to_bits(), Ordering::Release);
        Ok(())
    }

    /// Lays the page out as `layout` and sizes Chromium's view so a screencast frame is `frame` pixels (the view's
    /// DIP size rounds up for a view scale that is not an integer).
    ///
    /// A screencast frame is the view's size times the view's own scale (`Page.startScreencast` sizes it from the
    /// compositor viewport, never from the emulated `deviceScaleFactor`), and `Emulation.setDeviceMetricsOverride`
    /// alone sets the view to the layout size: a page laid out at 390 CSS px with `deviceScaleFactor` 2 on a 1× view
    /// streams 390 px frames. This is `Page.captureScreenshot`'s own recipe for a resolution above the view's: the
    /// view is sized apart from the layout (`Emulation.setVisibleSize`, then metrics with `dontSetVisibleSize`), and the emulated
    /// page is scaled by `deviceScaleFactor` over the view's scale so it fills the larger view. Chromium takes input
    /// in that scaled space, so a CSS point is sent at `emulation_scale` times its coordinates.
    pub async fn resize_framed(&self, layout: Viewport, frame: (u32, u32)) -> Result<()> {
        let (width, height) = visible_size(frame, self.view_scale)?;
        let scale = layout.device_scale_factor / self.view_scale;
        let mut metrics = layout.params()?;
        metrics["dontSetVisibleSize"] = json!(true);
        metrics["scale"] = json!(scale);
        // Chromium's SetVisibleSize replies in the browser; put it before the renderer's metrics acknowledgement.
        self.command_settled(
            "Emulation.setVisibleSize",
            json!({"width":width,"height":height}),
        )
        .await?;
        self.command_settled("Emulation.setDeviceMetricsOverride", metrics)
            .await?;
        self.emulation_scale
            .store(scale.to_bits(), Ordering::Release);
        Ok(())
    }

    /// The factor Chromium applies to the emulated page on top of its layout (1 unless `resize_framed` set one):
    /// `Input.dispatch*` coordinates in CSS pixels are taken at this multiple.
    pub fn emulation_scale(&self) -> f64 {
        f64::from_bits(self.emulation_scale.load(Ordering::Acquire))
    }

    /// CDP clip coordinates are CSS pixels; clip.scale and deviceScaleFactor are not rewritten.
    pub async fn capture(&self, mut options: Value) -> Result<Vec<u8>> {
        let object = options
            .as_object_mut()
            .ok_or_else(|| Error::new("invalid", "Capture options must be an object"))?;
        object.entry("format").or_insert(json!("png"));
        object.entry("fromSurface").or_insert(json!(true));
        let result = self.command("Page.captureScreenshot", options).await?;
        decoded(&result)
    }

    pub async fn pdf(&self, mut options: Value) -> Result<Vec<u8>> {
        let object = options
            .as_object_mut()
            .ok_or_else(|| Error::new("invalid", "PDF options must be an object"))?;
        object.insert("transferMode".into(), json!("ReturnAsBase64"));
        decoded(&self.command("Page.printToPDF", options).await?)
    }

    pub async fn start_screencast(&self, options: Value) -> Result<()> {
        self.command_settled("Page.startScreencast", options)
            .await?;
        Ok(())
    }

    /// ACK only after the compositor or phone stream consumed this frame. Never ACK an unrelated page's frame.
    pub async fn ack_frame(&self, session_id: i64) -> Result<()> {
        self.command_settled("Page.screencastFrameAck", json!({"sessionId":session_id}))
            .await?;
        Ok(())
    }

    pub async fn stop_screencast(&self) -> Result<()> {
        self.command_settled("Page.stopScreencast", json!({}))
            .await?;
        Ok(())
    }

    pub async fn close(&self) -> Result<()> {
        let _closing = self.closing.lock().await;
        if self.closed.load(Ordering::Acquire) {
            return Ok(());
        }
        if let Err(error) = self
            .transport
            .request_settled(
                "Target.closeTarget",
                json!({"targetId":self.target_id}),
                None,
            )
            .await
        {
            // Chromium rejects closing a target that is already gone, but the same code covers other refusals.
            if error.code != "cdp_error" || self.target_exists().await? {
                return Err(error);
            }
        }
        self.closed.store(true, Ordering::Release);
        Ok(())
    }

    /// `close`, then waits until Chromium no longer lists the target. A DevTools frontend closes after
    /// `Target.closeTarget` answers, and `Target.openDevTools` meanwhile hands back that closing frontend, so its page
    /// counts as closed only once the target is gone.
    pub async fn close_until_gone(&self, within: Duration) -> Result<()> {
        self.close().await?;
        tokio::time::timeout(within, async {
            while self.target_exists().await? {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            Ok(())
        })
        .await
        .map_err(|_| Error::new("timeout", "Chromium kept the closed target"))?
    }

    async fn target_exists(&self) -> Result<bool> {
        let targets = self
            .transport
            .request("Target.getTargets", json!({}), None)
            .await?;
        let infos = targets
            .get("targetInfos")
            .and_then(Value::as_array)
            .ok_or_else(|| Error::new("cdp", "Chromium returned no target list"))?;
        Ok(infos.iter().any(|info| {
            info.get("targetId").and_then(Value::as_str) == Some(self.target_id.as_str())
        }))
    }
}

/// Opens the DevTools frontend of `inspected` and attaches to it as a page. Its target is not a `page` the browser's
/// auto-attach filter takes, so it is attached here, without `Fetch` (its documents are the browser's own `devtools:`
/// files, which a Preview page's navigation rule refuses). A failure after the open closes the frontend again.
async fn adopt_devtools(
    transport: &Transport,
    inspected: &str,
    viewport: Viewport,
) -> Result<Page> {
    let metrics = viewport.params()?;
    let opened = transport
        .request("Target.openDevTools", json!({"targetId":inspected}), None)
        .await
        .map_err(|error| Error::new(error.code, format!("DevTools open: {}", error.message)))?;
    let target_id = string_field(&opened, "targetId")?;
    if target_id == inspected {
        return Err(Error::new(
            "cdp",
            "Chromium returned the inspected page as its DevTools",
        ));
    }
    let attached = async {
        let attached = transport
            .request(
                "Target.attachToTarget",
                json!({"targetId":target_id,"flatten":true}),
                None,
            )
            .await?;
        string_field(&attached, "sessionId")
    }
    .await;
    let session_id = match attached {
        Ok(session_id) => session_id,
        Err(error) => {
            let _ = transport
                .request("Target.closeTarget", json!({"targetId":target_id}), None)
                .await;
            return Err(Error::new(
                error.code,
                format!("DevTools attach: {}", error.message),
            ));
        }
    };
    let mut page = Page {
        target_id,
        session_id,
        transport: transport.clone(),
        closed: AtomicBool::new(false),
        closing: Mutex::new(()),
        view_scale: 1.0,
        emulation_scale: AtomicU64::new(1.0_f64.to_bits()),
    };
    let setup = async {
        page.view_scale = page
            .evaluate("window.devicePixelRatio", false)
            .await?
            .as_f64()
            .filter(|scale| scale.is_finite() && (0.25..=8.0).contains(scale))
            .ok_or_else(|| Error::new("cdp", "Chromium reported no usable view scale"))?;
        page.command("Emulation.setDeviceMetricsOverride", metrics)
            .await?;
        Ok::<(), Error>(())
    }
    .await;
    if let Err(error) = setup {
        let _ = page.close().await;
        return Err(Error::new(
            error.code,
            format!("DevTools setup: {}", error.message),
        ));
    }
    Ok(page)
}

fn evaluated(mut result: Value) -> Result<Value> {
    if result.get("exceptionDetails").is_some() {
        // Page exception text can contain credentials and local paths. The caller can inspect raw CDP when authorized.
        return Err(Error::new("failed", "Preview script threw an exception"));
    }
    Ok(result
        .pointer_mut("/result/value")
        .map(Value::take)
        .unwrap_or(Value::Null))
}

fn decoded(result: &Value) -> Result<Vec<u8>> {
    let data = result
        .get("data")
        .and_then(Value::as_str)
        .ok_or_else(|| Error::new("cdp", "Chromium returned no encoded bytes"))?;
    STANDARD
        .decode(data)
        .map_err(|_| Error::new("cdp", "Chromium returned invalid encoded bytes"))
}

/// A new private folder for one disposable Preview browser under `root`.
fn disposable_profile(root: &std::path::Path) -> Result<PathBuf> {
    loop {
        let id = PROFILE_ID.fetch_add(1, Ordering::Relaxed);
        let path = root.join(format!("preview-{}-{id}", std::process::id()));
        let directory = std::fs::DirBuilder::new();
        #[cfg(unix)]
        let directory = {
            use std::os::unix::fs::DirBuilderExt;
            let mut directory = directory;
            directory.mode(0o700);
            directory
        };
        // Creation cannot yield before ownership is recorded, and the profile is private from its first inode.
        match directory.create(&path) {
            Ok(()) => return Ok(path),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.into()),
        }
    }
}

fn string_field(value: &Value, key: &str) -> Result<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| Error::new("cdp", "Chromium returned no target or context identifier"))
}

/// The DIP size of a view whose device pixels are `frame` (each side 1..=16384, the largest frame a Preview paints),
/// given the view's own pixels per DIP. A scale that is not an integer rounds the DIP up to a whole one.
fn visible_size(frame: (u32, u32), view_scale: f64) -> Result<(u32, u32)> {
    let side = |pixels: u32| {
        let dip = (f64::from(pixels) / view_scale).ceil();
        ((1..=16384).contains(&pixels) && dip.is_finite() && dip >= 1.0).then_some(dip as u32)
    };
    match (side(frame.0), side(frame.1)) {
        (Some(width), Some(height)) => Ok((width, height)),
        _ => Err(Error::new("invalid", "Invalid Preview frame size")),
    }
}

fn web_url(url: &str) -> bool {
    if url == "about:blank" || url == "about:srcdoc" {
        return true;
    }
    url::Url::parse(url).is_ok_and(|parsed| {
        matches!(parsed.scheme(), "http" | "https") && parsed.host_str().is_some()
    })
}

fn interception(all_resources: bool) -> Value {
    // `handleAuthRequests`: a server's challenge to an intercepted request asks the person (`authenticate`) instead of
    // failing at once in a headless browser.
    if all_resources {
        json!({"patterns":[{"urlPattern":"*","requestStage":"Request"}],"handleAuthRequests":true})
    } else {
        json!({"patterns":[{"urlPattern":"*","resourceType":"Document","requestStage":"Request"}],
            "handleAuthRequests":true})
    }
}

fn auto_attach() -> Value {
    json!({"autoAttach":true,"waitForDebuggerOnStart":true,"flatten":true,
        "filter":[{"type":"page"},{"type":"iframe"}]})
}

async fn enforce_policy(
    transport: Transport,
    mut events: broadcast::Receiver<Event>,
    handler: Option<Arc<dyn NavigationHandler>>,
    initializations: Arc<Initializations>,
    requests: Option<Arc<Requests>>,
) {
    let mut operations = tokio::task::JoinSet::new();
    let prompts = Arc::new(std::sync::Mutex::new(Prompts::default()));
    loop {
        tokio::select! {
            result = operations.join_next(), if !operations.is_empty() => {
                if !matches!(result, Some(Ok(Ok(())))) {
                    let _ = transport.shutdown().await;
                    return;
                }
            }
            event = events.recv() => {
                let event = match event {
                    Ok(event) => event,
                    Err(_) => {
                        let _ = transport.shutdown().await;
                        return;
                    }
                };
                if event.method == "Fetch.authRequired" {
                    // Waits on the person for minutes: never in `operations`, whose bound ends the browser.
                    answer_auth(transport.clone(), event, handler.clone(), Arc::clone(&prompts));
                    continue;
                }
                if !matches!(event.method.as_str(), "Target.attachedToTarget" | "Target.detachedFromTarget" | "Fetch.requestPaused") {
                    continue;
                }
                if operations.len() >= 256 {
                    let _ = transport.shutdown().await;
                    return;
                }
                let transport = transport.clone();
                let handler = handler.clone();
                let initializations = initializations.clone();
                let requests = requests.clone();
                operations.spawn(async move {
                    policy_event(&transport, &event, handler.as_deref(), &initializations, requests.as_deref()).await
                });
            }
        }
    }
}

/// Open sign-in prompts across the browser: more at once are cancelled (a page asking from many frames).
const MAX_PROMPTS: usize = 3;

/// The challenges waiting on one prompt, by tab session, origin and realm: one answer serves them all.
#[derive(Default)]
struct Prompts {
    waiting: std::collections::HashMap<String, Vec<tokio::sync::oneshot::Sender<Value>>>,
}

/// Answers a `Fetch.authRequired` without holding the policy loop: a proxy's challenge gets Chromium's own answer, a
/// server's asks the person once per session, origin and realm (`authenticate`), and one past `MAX_PROMPTS` or with no
/// one to ask is cancelled (the page shows the server's 401).
fn answer_auth(
    transport: Transport,
    event: Event,
    handler: Option<Arc<dyn NavigationHandler>>,
    prompts: Arc<std::sync::Mutex<Prompts>>,
) {
    let Ok(id) = string_field(&event.params, "requestId") else {
        return;
    };
    let field = |name: &str| {
        event
            .params
            .pointer(&format!("/authChallenge/{name}"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned()
    };
    let respond = {
        let session = event.session_id.clone();
        move |answer: Value| async move {
            let _ = transport
                .request(
                    "Fetch.continueWithAuth",
                    json!({"requestId":id,"authChallengeResponse":answer}),
                    session.as_deref(),
                )
                .await;
        }
    };
    let cancel = json!({"response":"CancelAuth"});
    let (Some(handler), Some(session_id)) = (handler, event.session_id.clone()) else {
        tokio::spawn(respond(cancel));
        return;
    };
    if field("source") == "Proxy" {
        tokio::spawn(respond(json!({"response":"Default"})));
        return;
    }
    let challenge = AuthChallenge {
        session_id,
        url: event
            .params
            .pointer("/request/url")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        origin: field("origin"),
        scheme: field("scheme"),
        realm: field("realm"),
    };
    let key = format!(
        "{}\u{0}{}\u{0}{}",
        challenge.session_id, challenge.origin, challenge.realm
    );
    let (answer, received) = tokio::sync::oneshot::channel();
    let asks = {
        let mut prompts = prompts.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(waiters) = prompts.waiting.get_mut(&key) {
            waiters.push(answer);
            false
        } else if prompts.waiting.len() >= MAX_PROMPTS {
            drop(prompts);
            tokio::spawn(respond(cancel));
            return;
        } else {
            prompts.waiting.insert(key.clone(), vec![answer]);
            true
        }
    };
    if asks {
        tokio::spawn(async move {
            let credentials = tokio::time::timeout(AUTH_WAIT, handler.authenticate(challenge))
                .await
                .ok()
                .flatten();
            let answer = match credentials {
                Some(credentials) => json!({"response":"ProvideCredentials",
                    "username":credentials.username,"password":credentials.password}),
                None => json!({"response":"CancelAuth"}),
            };
            let waiters = prompts
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .waiting
                .remove(&key)
                .unwrap_or_default();
            for waiter in waiters {
                let _ = waiter.send(answer.clone());
            }
        });
    }
    tokio::spawn(async move {
        let answer = received.await.unwrap_or(cancel);
        respond(answer).await;
    });
}

async fn policy_event(
    transport: &Transport,
    event: &Event,
    handler: Option<&dyn NavigationHandler>,
    initializations: &Initializations,
    requests: Option<&Requests>,
) -> Result<()> {
    match event.method.as_str() {
        "Target.attachedToTarget" => {
            let waiting = event
                .params
                .get("waitingForDebugger")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if !waiting {
                return Ok(());
            }
            let target = event
                .params
                .get("targetInfo")
                .ok_or_else(|| Error::new("cdp", "Missing attached target"))?;
            let id = string_field(target, "targetId")?;
            let session = string_field(&event.params, "sessionId")?;
            if target.get("openerId").is_some() {
                transport
                    .request(
                        "Fetch.enable",
                        interception(requests.is_some()),
                        Some(&session),
                    )
                    .await?;
                // A paused popup can hold window.open and the opener's input reply. Close first, then release that pause.
                let (closed, resumed) = tokio::join!(
                    transport.request("Target.closeTarget", json!({"targetId":id}), None),
                    transport.request("Runtime.runIfWaitingForDebugger", json!({}), Some(&session)),
                );
                for result in [closed, resumed] {
                    if let Err(error) = result
                        && error.code != "cdp_error"
                    {
                        return Err(error);
                    }
                }
            } else {
                let (completion, owner) = initializations.begin(&id, &session).await;
                let result: Result<_> = async {
                    let attached = if owner {
                        transport
                            .request("Page.enable", json!({}), Some(&session))
                            .await?;
                        transport
                            .request("Runtime.enable", json!({}), Some(&session))
                            .await?;
                        transport
                            .request("Network.enable", json!({}), Some(&session))
                            .await?;
                        transport
                            .request(
                                "Fetch.enable",
                                interception(requests.is_some()),
                                Some(&session),
                            )
                            .await?;
                        transport
                            .request("Target.setAutoAttach", auto_attach(), Some(&session))
                            .await?;
                        initializations
                            .initialize(transport, target, &session)
                            .await?
                    } else {
                        initializations.wait(&id).await?
                    };
                    transport
                        .request("Runtime.runIfWaitingForDebugger", json!({}), Some(&session))
                        .await?;
                    Ok(attached)
                }
                .await;
                if owner {
                    completion.send_replace(Some(result.clone()));
                }
                result?;
            }
        }
        "Target.detachedFromTarget" => {
            if let (Some(target), Some(session)) = (
                event.params.get("targetId").and_then(Value::as_str),
                event.params.get("sessionId").and_then(Value::as_str),
            ) {
                initializations.detached(target, session).await;
            }
        }
        "Fetch.requestPaused" => {
            let id = string_field(&event.params, "requestId")?;
            let url = event
                .params
                .pointer("/request/url")
                .and_then(Value::as_str)
                .unwrap_or("");
            let target = match transport
                .request(
                    "Target.getTargetInfo",
                    json!({}),
                    event.session_id.as_deref(),
                )
                .await
            {
                Ok(target) => target,
                Err(error) if error.code == "cdp_error" => return Ok(()),
                Err(error) => return Err(error),
            };
            let popup = target.pointer("/targetInfo/openerId").is_some();
            let document =
                event.params.get("resourceType").and_then(Value::as_str) == Some("Document");
            let mut allowed = !popup && (!document || web_url(url));
            if allowed
                && document
                && let Some(handler) = handler
            {
                let session = event
                    .session_id
                    .as_deref()
                    .ok_or_else(|| Error::new("cdp", "Missing navigation session"))?;
                let navigation = Navigation {
                    session_id: session.to_owned(),
                    frame_id: string_field(&event.params, "frameId")?,
                    request_id: id.clone(),
                    url: url.to_owned(),
                };
                allowed = tokio::time::timeout(Duration::from_secs(2), handler.allow(navigation))
                    .await
                    .unwrap_or_else(|_| {
                        handler.navigation_expired(session, &id);
                        false
                    });
            }
            if allowed && let Some(requests) = requests {
                let target = target
                    .get("targetInfo")
                    .ok_or_else(|| Error::new("cdp", "Paused request has no target"))?;
                match requests.handle(transport, target, event).await {
                    Ok(RequestDisposition::Handled) => return Ok(()),
                    Ok(RequestDisposition::Unhandled) => {}
                    Err(_) => {
                        if let Err(error) = transport
                            .request(
                                "Fetch.failRequest",
                                json!({"requestId":id,"errorReason":"Failed"}),
                                event.session_id.as_deref(),
                            )
                            .await
                            && error.code != "cdp_error"
                        {
                            return Err(error);
                        }
                        return Ok(());
                    }
                }
            }
            let (method, params) = if allowed {
                ("Fetch.continueRequest", json!({"requestId":id}))
            } else {
                (
                    "Fetch.failRequest",
                    json!({"requestId":id,"errorReason":if document { "Aborted" } else { "BlockedByClient" }}),
                )
            };
            if let Err(error) = transport
                .request(method, params, event.session_id.as_deref())
                .await
            {
                // This static response also races ordinary navigation cancellation and target disposal.
                if error.code != "cdp_error" {
                    return Err(error);
                }
            }
        }
        _ => {}
    }
    Ok(())
}

/// A cancelled creation has an uncertain side effect. End its browser instead of leaving an unowned context or target.
struct Creation {
    transport: Option<Transport>,
}
impl Creation {
    fn new(transport: &Transport) -> Self {
        Self {
            transport: Some(transport.clone()),
        }
    }
    fn commit(&mut self) {
        self.transport = None;
    }
}
impl Drop for Creation {
    fn drop(&mut self) {
        if let Some(transport) = self.transport.take()
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            runtime.spawn(async move {
                let _ = transport.shutdown().await;
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::test_support::{command, connected};
    use tokio::io::{AsyncWriteExt, BufReader};

    #[tokio::test]
    async fn redirect_policy_and_the_browser_reply_use_the_fetch_hop_id() {
        struct DenyRedirect;
        impl NavigationHandler for DenyRedirect {
            fn allow(&self, navigation: Navigation) -> Pin<Box<dyn Future<Output = bool> + Send>> {
                assert_eq!(navigation.request_id, "second");
                assert_eq!(navigation.frame_id, "root");
                assert_eq!(navigation.session_id, "page");
                Box::pin(async { false })
            }
        }
        assert_aborted(Arc::new(DenyRedirect)).await;
    }

    #[tokio::test(start_paused = true)]
    async fn expired_navigation_reports_the_hop_and_still_aborts_at_two_seconds() {
        #[derive(Default)]
        struct Waiting(AtomicBool);
        impl NavigationHandler for Waiting {
            fn allow(&self, _: Navigation) -> Pin<Box<dyn Future<Output = bool> + Send>> {
                Box::pin(std::future::pending())
            }
            fn navigation_expired(&self, session: &str, request: &str) {
                assert_eq!((session, request), ("page", "second"));
                assert!(!self.0.swap(true, Ordering::SeqCst));
            }
        }
        let waiting = Arc::new(Waiting::default());
        let started = tokio::time::Instant::now();
        assert_aborted(waiting.clone()).await;
        assert_eq!(started.elapsed(), Duration::from_secs(2));
        assert!(waiting.0.load(Ordering::SeqCst));
    }

    async fn assert_aborted(handler: Arc<dyn NavigationHandler>) {
        let (transport, peer) = connected(Duration::from_secs(10));
        let (read, mut write) = tokio::io::split(peer);
        let mut read = BufReader::new(read);
        let task = tokio::spawn(async move {
            let event = Event {
                method: "Fetch.requestPaused".into(),
                session_id: Some("page".into()),
                params: Arc::new(json!({
                    "requestId":"second","redirectedRequestId":"first","networkId":"chain",
                    "resourceType":"Document","frameId":"root","request":{"url":"https://site.invalid/"}
                })),
            };
            let initializations = Initializations::new(None, Duration::from_secs(10));
            policy_event(
                &transport,
                &event,
                Some(handler.as_ref()),
                &initializations,
                None,
            )
            .await
        });
        let target = command(&mut read).await;
        assert_eq!(target["method"], "Target.getTargetInfo");
        reply(&mut write, &target, r#""result":{"targetInfo":{}}"#).await;
        let failed = command(&mut read).await;
        assert_eq!(failed["method"], "Fetch.failRequest");
        assert_eq!(
            failed["params"],
            json!({"requestId":"second","errorReason":"Aborted"})
        );
        reply(&mut write, &failed, r#""result":{}"#).await;
        task.await.unwrap().unwrap();
    }

    async fn closing(targets: Value) -> (Result<()>, bool, Vec<String>) {
        let (transport, peer) = connected(Duration::from_secs(10));
        let page = Arc::new(Page {
            target_id: "page-1".into(),
            session_id: "session-1".into(),
            transport,
            closed: AtomicBool::new(false),
            closing: Mutex::new(()),
            view_scale: 1.0,
            emulation_scale: AtomicU64::new(1.0_f64.to_bits()),
        });
        let (read, mut write) = tokio::io::split(peer);
        let mut read = BufReader::new(read);
        let task = {
            let page = Arc::clone(&page);
            tokio::spawn(async move { page.close().await })
        };
        let mut methods = Vec::new();
        let close = command(&mut read).await;
        methods.push(close["method"].as_str().unwrap().to_owned());
        let id = close["id"].as_u64().unwrap();
        write
            .write_all(
                format!("{{\"id\":{id},\"error\":{{\"code\":-32602,\"message\":\"No target with given id found\"}}}}\0")
                    .as_bytes(),
            )
            .await
            .unwrap();
        let list = command(&mut read).await;
        methods.push(list["method"].as_str().unwrap().to_owned());
        let id = list["id"].as_u64().unwrap();
        write
            .write_all(format!("{{\"id\":{id},\"result\":{targets}}}\0").as_bytes())
            .await
            .unwrap();
        let result = task.await.unwrap();
        (result, page.closed.load(Ordering::Acquire), methods)
    }

    async fn reply(
        write: &mut tokio::io::WriteHalf<tokio::io::DuplexStream>,
        request: &Value,
        body: &str,
    ) {
        let id = request["id"].as_u64().unwrap();
        let session = request["sessionId"]
            .as_str()
            .map(|s| format!(",\"sessionId\":\"{s}\""))
            .unwrap_or_default();
        write
            .write_all(format!("{{\"id\":{id}{session},{body}}}\0").as_bytes())
            .await
            .unwrap();
    }

    fn devtools_viewport() -> Viewport {
        Viewport {
            width: 900,
            height: 300,
            device_scale_factor: 2.0,
        }
    }

    #[tokio::test]
    async fn devtools_open_for_the_inspected_target_only_and_attach_as_a_page() {
        let (transport, peer) = connected(Duration::from_secs(10));
        let task =
            tokio::spawn(
                async move { adopt_devtools(&transport, "page-b", devtools_viewport()).await },
            );
        let (read, mut write) = tokio::io::split(peer);
        let mut read = BufReader::new(read);
        let open = command(&mut read).await;
        assert_eq!(open["method"], "Target.openDevTools");
        assert_eq!(open["params"], json!({"targetId":"page-b"}));
        assert!(open.get("sessionId").is_none());
        reply(
            &mut write,
            &open,
            "\"result\":{\"targetId\":\"devtools-b\"}",
        )
        .await;
        let attach = command(&mut read).await;
        assert_eq!(attach["method"], "Target.attachToTarget");
        assert_eq!(
            attach["params"],
            json!({"targetId":"devtools-b","flatten":true})
        );
        reply(
            &mut write,
            &attach,
            "\"result\":{\"sessionId\":\"dt-session\"}",
        )
        .await;
        let scale = command(&mut read).await;
        assert_eq!(scale["method"], "Runtime.evaluate");
        assert_eq!(scale["sessionId"], "dt-session");
        reply(&mut write, &scale, "\"result\":{\"result\":{\"value\":2}}").await;
        let metrics = command(&mut read).await;
        assert_eq!(metrics["method"], "Emulation.setDeviceMetricsOverride");
        assert_eq!(metrics["sessionId"], "dt-session");
        assert_eq!(metrics["params"]["width"], 900);
        reply(&mut write, &metrics, "\"result\":{}").await;
        let page = task.await.unwrap().unwrap();
        assert_eq!(page.target_id, "devtools-b");
        assert_eq!(page.session_id, "dt-session");
        assert_eq!(page.view_scale, 2.0);
    }

    #[tokio::test]
    async fn a_devtools_frontend_that_cannot_be_attached_is_closed_again() {
        let (transport, peer) = connected(Duration::from_secs(10));
        let task =
            tokio::spawn(
                async move { adopt_devtools(&transport, "page-a", devtools_viewport()).await },
            );
        let (read, mut write) = tokio::io::split(peer);
        let mut read = BufReader::new(read);
        let open = command(&mut read).await;
        reply(
            &mut write,
            &open,
            "\"result\":{\"targetId\":\"devtools-a\"}",
        )
        .await;
        let attach = command(&mut read).await;
        reply(
            &mut write,
            &attach,
            "\"error\":{\"code\":-32602,\"message\":\"No target with given id found\"}",
        )
        .await;
        let close = command(&mut read).await;
        assert_eq!(close["method"], "Target.closeTarget");
        assert_eq!(close["params"], json!({"targetId":"devtools-a"}));
        reply(&mut write, &close, "\"result\":{\"success\":true}").await;
        let error = task.await.unwrap().err().unwrap();
        assert_eq!(error.code, "cdp_error");
        assert!(error.message.starts_with("DevTools attach:"));
    }

    #[tokio::test]
    async fn the_inspected_page_is_never_taken_as_its_own_devtools() {
        let (transport, peer) = connected(Duration::from_secs(10));
        let task =
            tokio::spawn(
                async move { adopt_devtools(&transport, "page-a", devtools_viewport()).await },
            );
        let (read, mut write) = tokio::io::split(peer);
        let mut read = BufReader::new(read);
        let open = command(&mut read).await;
        reply(&mut write, &open, "\"result\":{\"targetId\":\"page-a\"}").await;
        assert_eq!(task.await.unwrap().err().unwrap().code, "cdp");
    }

    #[tokio::test]
    async fn rejected_close_succeeds_only_when_the_target_is_actually_gone() {
        let (gone, closed, methods) = closing(json!({"targetInfos":[{"targetId":"other"}]})).await;
        assert!(gone.is_ok());
        assert!(closed);
        assert_eq!(methods, ["Target.closeTarget", "Target.getTargets"]);

        let (refused, closed, _) = closing(json!({"targetInfos":[{"targetId":"page-1"}]})).await;
        assert_eq!(refused.unwrap_err().code, "cdp_error");
        assert!(!closed);

        let (malformed, closed, _) = closing(json!({})).await;
        assert_eq!(malformed.unwrap_err().code, "cdp");
        assert!(!closed);
    }

    #[tokio::test]
    async fn submitted_page_commands_are_queued_before_their_replies_are_awaited() {
        let (transport, peer) = connected(Duration::from_secs(10));
        let page = Page {
            target_id: "page-1".into(),
            session_id: "session-1".into(),
            transport,
            closed: AtomicBool::new(false),
            closing: Mutex::new(()),
            view_scale: 1.0,
            emulation_scale: AtomicU64::new(1.0_f64.to_bits()),
        };
        let first = page
            .submit_command("Runtime.evaluate", json!({"n": 1}))
            .unwrap();
        let second = page
            .submit_command("Input.insertText", json!({"n": 2}))
            .unwrap();
        let (read, mut write) = tokio::io::split(peer);
        let mut read = BufReader::new(read);
        let a = command(&mut read).await;
        let b = command(&mut read).await;
        assert_eq!(a["method"], "Runtime.evaluate");
        assert_eq!(b["method"], "Input.insertText");
        assert_eq!(a["sessionId"], "session-1");
        for value in [&b, &a] {
            let id = value["id"].as_u64().unwrap();
            write
                .write_all(
                    format!(
                        "{{\"id\":{id},\"sessionId\":\"session-1\",\"result\":{{\"id\":{id}}}}}\0"
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
        }
        assert_eq!(second.receive().await.unwrap()["id"], b["id"]);
        assert_eq!(first.receive().await.unwrap()["id"], a["id"]);

        page.closed.store(true, Ordering::Release);
        assert_eq!(
            page.submit_command("Runtime.evaluate", json!({}))
                .err()
                .unwrap()
                .code,
            "gone"
        );
    }

    #[tokio::test]
    async fn a_submitted_navigation_is_queued_ahead_of_a_later_stop_and_answers_after_it() {
        let (transport, peer) = connected(Duration::from_secs(10));
        let page = Page {
            target_id: "page-1".into(),
            session_id: "session-1".into(),
            transport,
            closed: AtomicBool::new(false),
            closing: Mutex::new(()),
            view_scale: 1.0,
            emulation_scale: AtomicU64::new(1.0_f64.to_bits()),
        };
        assert_eq!(
            page.submit_navigation("file:///secret").err().unwrap().code,
            "denied"
        );
        let navigation = page.submit_navigation("http://127.0.0.1:1/slow").unwrap();
        let stop = page.submit_command("Page.stopLoading", json!({})).unwrap();
        let (read, mut write) = tokio::io::split(peer);
        let mut read = BufReader::new(read);
        let first = command(&mut read).await;
        let second = command(&mut read).await;
        assert_eq!(first["method"], "Page.navigate");
        assert_eq!(first["params"]["url"], "http://127.0.0.1:1/slow");
        assert_eq!(first["sessionId"], "session-1");
        assert_eq!(second["method"], "Page.stopLoading");
        for (value, result) in [
            (&second, "{}"),
            (&first, "{\"errorText\":\"net::ERR_ABORTED\"}"),
        ] {
            let id = value["id"].as_u64().unwrap();
            write
                .write_all(
                    format!("{{\"id\":{id},\"sessionId\":\"session-1\",\"result\":{result}}}\0")
                        .as_bytes(),
                )
                .await
                .unwrap();
        }
        stop.receive().await.unwrap();
        assert_eq!(
            navigation.receive().await.unwrap()["errorText"],
            "net::ERR_ABORTED"
        );
    }

    #[test]
    fn navigation_never_accepts_files_or_script_schemes() {
        for url in [
            "file:///secret",
            "javascript:alert(1)",
            "data:text/html,secret",
            "chrome://version",
            "https:",
            "about:config",
        ] {
            assert!(!web_url(url), "{url}");
        }
        for url in [
            "https://example.invalid/",
            "http://127.0.0.1:1234/",
            "about:blank",
            "about:srcdoc",
        ] {
            assert!(web_url(url), "{url}");
        }
    }

    #[test]
    fn the_view_is_the_frame_over_its_own_scale() {
        assert_eq!(visible_size((780, 1400), 1.0).unwrap(), (780, 1400));
        assert_eq!(visible_size((780, 1400), 2.0).unwrap(), (390, 700));
        assert_eq!(visible_size((781, 1401), 2.0).unwrap(), (391, 701));
        assert!(visible_size((0, 1400), 1.0).is_err());
        assert!(visible_size((16385, 1400), 1.0).is_err());
        assert!(visible_size((780, 16385), 1.0).is_err());
        assert!(visible_size((131_072, 1400), 8.0).is_err());
        assert_eq!(visible_size((16384, 16384), 8.0).unwrap(), (2048, 2048));
        assert!(visible_size((780, 1400), 0.0).is_err());
    }

    #[test]
    fn rejects_nonfinite_or_unbounded_capture_geometry() {
        for scale in [f64::NAN, f64::INFINITY, 0.0, 0.249, 9.0] {
            assert!(
                Viewport {
                    width: 100,
                    height: 100,
                    device_scale_factor: scale
                }
                .params()
                .is_err()
            );
        }
        assert!(
            Viewport {
                width: 0,
                height: 100,
                device_scale_factor: 1.0
            }
            .params()
            .is_err()
        );
    }
}
