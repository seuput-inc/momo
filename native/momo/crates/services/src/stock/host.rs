//! The desktop's current stock host and machine setup's admission decision. The desktop names one logical host;
//! its workers can be replaced under a live folder hold.
use super::{Launch, Msg, Worker, install_stamp};
use crate::server::{Call, Events, Fault, Reply};
use momo_base::relock::Relock;
use serde::Deserialize;
use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Mutex, OnceLock};
use tokio::sync::mpsc;

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Installation {
    #[default]
    Unknown,
    Missing,
    Broken,
    Outdated {
        version: String,
        minimum: String,
    },
    Present(Option<String>),
}

impl Installation {
    fn unavailable(&self) -> bool {
        matches!(self, Self::Missing | Self::Broken | Self::Outdated { .. })
    }
}

#[derive(Default)]
struct Availability {
    install: Installation,
    refused: bool,
}

impl Availability {
    fn observe(&mut self, install: Installation) -> Option<bool> {
        let previous = std::mem::replace(&mut self.install, install);
        if matches!(self.install, Installation::Present(_))
            && !matches!(previous, Installation::Present(_))
        {
            return Some(std::mem::take(&mut self.refused) || previous.unavailable());
        }
        None
    }
}

static AVAILABILITY: Mutex<Availability> = Mutex::new(Availability {
    install: Installation::Unknown,
    refused: false,
});

/// The setup push carries this edge to the waiting tabs. Reads of setup state never consume it.
pub fn observe_install(install: Installation) -> Option<bool> {
    AVAILABILITY.relock().observe(install)
}

pub(super) const DESKTOP: &str = "desktop";
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AppHost {
    bridge_dir: PathBuf,
    #[serde(default)]
    env: BTreeMap<String, String>,
}

static CURRENT: Mutex<Option<(Events, AppHost)>> = Mutex::new(None);

pub(super) fn bind(call: &Call) -> Result<Reply, Fault> {
    CURRENT
        .relock()
        .replace((call.events.clone(), call.params()?));
    Reply::json(&())
}

pub(super) fn output(host: &str) -> Option<Events> {
    if host != DESKTOP {
        return None;
    }
    CURRENT.relock().as_ref().map(|(owner, _)| owner.clone())
}

/// The desktop host and its owning connection, once the shell has bound it to this core.
pub fn desktop() -> Option<(&'static str, Events)> {
    output(DESKTOP).map(|events| (DESKTOP, events))
}

/// Variables added by the desktop after the core was started (its `stock.bind` snapshot).
pub fn desktop_env() -> BTreeMap<String, String> {
    CURRENT
        .relock()
        .as_ref()
        .map(|(_, app)| app.env.clone())
        .unwrap_or_default()
}

pub(super) fn close(events: &Events) {
    let mut current = CURRENT.relock();
    if current
        .as_ref()
        .is_some_and(|(owner, _)| !owner.reaches_another(events))
    {
        current.take();
    }
}

pub(super) fn admit(host: &str) -> Result<(), Fault> {
    if host == DESKTOP {
        let mut state = AVAILABILITY.relock();
        let message = match &state.install {
            Installation::Unknown | Installation::Present(_) => return Ok(()),
            Installation::Missing => "OMP is not installed yet".to_owned(),
            Installation::Broken => "OMP is installed but could not run".to_owned(),
            Installation::Outdated { version, minimum } => {
                format!("OMP {version} is too old. Momo requires OMP {minimum} or later.")
            }
        };
        state.refused = true;
        return Err(Fault::new("omp_unavailable", message));
    }
    Ok(())
}

type PackageEnv = fn(&str, &mut BTreeMap<String, String>) -> Option<String>;
type Probe = fn() -> Probing;
type Probing = Pin<Box<dyn Future<Output = Result<String, Fault>> + Send>>;

struct Runtime {
    package_env: PackageEnv,
    probe: Probe,
}

static RUNTIME: OnceLock<Runtime> = OnceLock::new();

pub fn set_runtime(package_env: PackageEnv, probe: Probe) {
    let _ = RUNTIME.set(Runtime { package_env, probe });
}

/// Keep the desktop's request and viewer order while setup checks a cached refusal.
/// A stop, cancellation, worker response or exit never waits for the probe. The lane
/// admits each released request once against the new observation, before preparation.
pub(super) struct Inbox {
    desktop: bool,
    messages: mpsc::UnboundedReceiver<Msg>,
    held: VecDeque<Msg>,
    refreshing: Option<Probing>,
}

impl Inbox {
    pub(super) fn channel(host: &str) -> (mpsc::UnboundedSender<Msg>, Self) {
        let (tx, messages) = mpsc::unbounded_channel();
        (
            tx,
            Self {
                desktop: host == DESKTOP,
                messages,
                held: VecDeque::new(),
                refreshing: None,
            },
        )
    }

    pub(super) async fn recv(&mut self) -> Option<Msg> {
        if !self.desktop {
            return self.messages.recv().await;
        }
        loop {
            if let Some(refreshing) = &mut self.refreshing {
                let msg = tokio::select! {
                    // An already queued stop or withdrawal precedes a refresh just completed.
                    biased;
                    msg = self.messages.recv() => msg?,
                    // Setup publishes the gate before answering, even when the probe fails.
                    _ = refreshing => {
                        self.refreshing = None;
                        continue;
                    }
                };
                match msg {
                    Msg::Request { .. } | Msg::ViewerSeen { .. } => self.held.push_back(msg),
                    Msg::GaveUp(id) => {
                        self.held.retain(|held| !matches!(held, Msg::Request { id: waiting, .. } if *waiting == id));
                        return Some(msg);
                    }
                    _ => return Some(msg),
                }
            } else if let Some(msg) = self.held.pop_front() {
                return Some(msg);
            } else {
                let msg = self.messages.recv().await?;
                if matches!(msg, Msg::Request { .. })
                    && AVAILABILITY.relock().install.unavailable()
                    && let Some(runtime) = RUNTIME.get()
                {
                    self.held.push_back(msg);
                    self.refreshing = Some((runtime.probe)());
                } else {
                    return Some(msg);
                }
            }
        }
    }
}

pub(super) type Start = Pin<Box<dyn Future<Output = Result<Launch, Fault>> + Send>>;

/// A bound desktop has no main process to answer stock.launch. Join the first tab's
/// profile-aware probe if setup has not yet supplied the bin. After a failed probe
/// retry only with a bin that setup supplied in the meantime.
pub(super) fn desktop_start(host: &str, worker: Worker, probe_failed: bool) -> Option<Start> {
    if host != DESKTOP {
        return None;
    }
    let mut state = AVAILABILITY.relock();
    let current = CURRENT.relock();
    let (_, app) = current.as_ref()?;
    let bin = match &state.install {
        Installation::Present(Some(bin)) => Some(bin.clone()),
        _ if probe_failed => {
            state.refused = true;
            return None;
        }
        _ => None,
    };
    let bridge_dir = app.bridge_dir.clone();
    let env = app.env.clone();
    Some(Box::pin(async move {
        let bin = match bin {
            Some(bin) => bin,
            None => {
                let runtime = RUNTIME
                    .get()
                    .ok_or_else(|| Fault::internal("No desktop omp probe"))?;
                (runtime.probe)().await?
            }
        };
        launch(
            Installed {
                bin,
                bridge_dir,
                env,
            },
            worker,
        )
        .await
    }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Installed {
    bin: String,
    bridge_dir: PathBuf,
    env: BTreeMap<String, String>,
}

pub(super) async fn launch(omp: Installed, worker: Worker) -> Result<Launch, Fault> {
    let mut env = crate::run::over_spawn_env(&omp.env).await;
    tokio::task::spawn_blocking(move || {
        let root = RUNTIME
            .get()
            .and_then(|runtime| (runtime.package_env)(&omp.bin, &mut env))
            .ok_or_else(|| Fault::new("stock_launch", "Cannot locate omp package"))?;
        env.retain(|key, _| {
            !matches!(
                key.to_ascii_uppercase().as_str(),
                "MOMO_SOCKET"
                    | "MOMO_CONTROL_DIR"
                    | "MOMO_CONTROL_OFF"
                    | "MOMO_CLI_COMMAND"
                    | "MOMO_SESSION_LEASE"
                    | "MOMO_BOT_RESTART"
                    | "MOMO_HUB_TOKEN"
                    | "MOMO_CLIENTS_TOKEN"
                    | "MOMO_SHELL_TOKEN"
            )
        });
        env.insert("PI_NOTIFICATIONS".into(), "off".into());
        let stamp_files = if worker == Worker::Terminals {
            Vec::new()
        } else {
            install_stamp::files(root.as_ref())
        };
        env.insert("OMP_PACKAGE_ROOT".into(), root);
        Ok(Launch {
            bin: "bun".into(),
            args: vec![
                omp.bridge_dir
                    .join("stock-helper/host.ts")
                    .to_string_lossy()
                    .into_owned(),
                worker.name().into(),
            ],
            env,
            stamp_files,
        })
    })
    .await
    .map_err(Fault::internal)?
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test(start_paused = true)]
    async fn first_desktop_request_probes_locally_and_a_refusal_does_not_strand_the_lane() {
        use crate::server::Scope;
        use serde_json::json;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::Duration;
        static REFRESHES: AtomicUsize = AtomicUsize::new(0);

        let (events, _keep, mut frames) = Events::capture();
        bind(&Call {
            events: events.clone(),
            scope: Scope::detached(),
            params: serde_json::value::to_raw_value(&json!({"bridgeDir":"bridge"})).unwrap(),
            bin: None,
        })
        .unwrap();
        set_runtime(
            |bin, _| (bin == "detected").then(|| bin.to_owned()),
            || {
                Box::pin(async {
                    if AVAILABILITY.relock().install.unavailable() {
                        if REFRESHES.fetch_add(1, Ordering::Relaxed) > 0 {
                            observe_install(Installation::Present(Some("restored".into())));
                            return Ok("restored".into());
                        }
                        observe_install(Installation::Outdated {
                            version: "1.0".into(),
                            minimum: "2.0".into(),
                        });
                    }
                    Err(Fault::new("omp_unavailable", "not installed"))
                })
            },
        );

        // The shell never consumes stock.launch. Both the original read and a
        // later lease probe must see the refusal instead of a stock_timeout.
        for method in ["sessions.list", "sessions.owned"] {
            let err = crate::stock::request_in_process(
                &events,
                DESKTOP,
                method,
                &json!({}),
                Duration::from_secs(30),
            )
            .await
            .unwrap_err();
            assert_eq!(err.code, "omp_unavailable");
        }
        assert!(frames.try_recv().is_err());
        assert_eq!(REFRESHES.load(Ordering::Relaxed), 0);
        observe_install(Installation::Missing);
        let err = crate::stock::request_in_process(
            &events,
            DESKTOP,
            "sessions.list",
            &json!({}),
            Duration::from_secs(30),
        )
        .await
        .unwrap_err();
        assert_eq!(err.code, "omp_unavailable");
        assert!(
            err.message.contains("1.0") && err.message.contains("2.0"),
            "{}",
            err.message
        );
        assert_eq!(REFRESHES.load(Ordering::Relaxed), 1);

        // An external repair lets this same request reach launch. The package
        // seam rejects the fake path so no worker is actually started.
        let err = crate::stock::request_in_process(
            &events,
            DESKTOP,
            "sessions.list",
            &json!({}),
            Duration::from_secs(30),
        )
        .await
        .unwrap_err();
        assert_eq!(err.code, "stock_launch");
        assert_eq!(REFRESHES.load(Ordering::Relaxed), 2);
        observe_install(Installation::Broken);
        assert!(admit(DESKTOP).unwrap_err().message.contains("run"));
        observe_install(Installation::Missing);
        assert!(
            admit(DESKTOP)
                .unwrap_err()
                .message
                .contains("not installed")
        );
        assert!(admit("isolated").is_ok());
        assert_eq!(
            observe_install(Installation::Present(Some("detected".into()))),
            Some(true)
        );
        let start = desktop_start(DESKTOP, Worker::Stock, false)
            .unwrap()
            .await
            .unwrap();
        assert_eq!(start.env["OMP_PACKAGE_ROOT"], "detected");
        assert!(desktop_start("isolated", Worker::Stock, false).is_none());
        crate::stock::close_all(&events).await;
        observe_install(Installation::Unknown);
    }

    #[tokio::test(start_paused = true)]
    async fn recheck_preserves_order_and_does_not_delay_withdrawal_or_stop() {
        use crate::stock::{Input, Tuning};
        use tokio::sync::oneshot;

        let (events, _keep, _frames) = Events::capture();
        let (tx, mut inbox) = Inbox::channel(DESKTOP);
        let (release, ready) = oneshot::channel();
        inbox.refreshing = Some(Box::pin(async move {
            ready.await.unwrap();
            Ok("restored".into())
        }));
        for id in [1, 2, 3] {
            tx.send(Msg::Request {
                id,
                method: "sessions.list".into(),
                input: Input::Line(Vec::new()),
                timeout: std::time::Duration::from_secs(30),
                tuning: Tuning::default(),
                events: events.clone(),
                reply: oneshot::channel().0,
            })
            .unwrap();
        }
        tx.send(Msg::GaveUp(2)).unwrap();
        assert!(matches!(inbox.recv().await, Some(Msg::GaveUp(2))));
        release.send(()).unwrap();
        assert!(matches!(
            inbox.recv().await,
            Some(Msg::Request { id: 1, .. })
        ));
        assert!(matches!(
            inbox.recv().await,
            Some(Msg::Request { id: 3, .. })
        ));

        inbox.refreshing = Some(Box::pin(std::future::pending()));
        tx.send(Msg::Stop(oneshot::channel().0)).unwrap();
        assert!(matches!(inbox.recv().await, Some(Msg::Stop(_))));
    }

    #[test]
    fn only_the_edge_to_usable_wakes_tabs_and_reports_refused_readers() {
        let mut state = Availability::default();
        let present = Installation::Present(Some("omp".into()));
        assert_eq!(state.observe(Installation::Unknown), None);
        assert_eq!(state.observe(present.clone()), Some(false));
        assert_eq!(state.observe(present.clone()), None);
        assert_eq!(state.observe(Installation::Missing), None);
        assert_eq!(state.observe(present.clone()), Some(true));
        for unavailable in [
            Installation::Broken,
            Installation::Outdated {
                version: "1.0".into(),
                minimum: "2.0".into(),
            },
        ] {
            assert_eq!(state.observe(unavailable), None);
            assert_eq!(state.observe(present.clone()), Some(true));
            assert_eq!(state.observe(present.clone()), None);
        }
        assert_eq!(state.observe(Installation::Unknown), None);
        state.refused = true;
        assert_eq!(state.observe(present.clone()), Some(true));
        assert_eq!(state.observe(Installation::Unknown), None);
        assert_eq!(state.observe(present), Some(false));
    }
}
