//! The desktop's current stock host and machine setup's admission decision. The desktop names one logical host;
//! its workers can be replaced under a live folder hold.
use super::{Launch, Worker, install_stamp};
use crate::server::{Call, Events, Fault, Reply};
use momo_base::relock::Relock;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Mutex, OnceLock};

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Installation {
    #[default]
    Unknown,
    Missing,
    Present(Option<String>),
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
            return Some(std::mem::take(&mut self.refused) || previous == Installation::Missing);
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
        if state.install == Installation::Missing {
            state.refused = true;
            return Err(Fault::new("omp_unavailable", "omp is not installed yet"));
        }
    }
    Ok(())
}

type PackageEnv = fn(&str, &mut BTreeMap<String, String>) -> Option<String>;
type Probe = fn() -> Pin<Box<dyn Future<Output = Result<String, Fault>> + Send>>;

struct Runtime {
    package_env: PackageEnv,
    probe: Probe,
}

static RUNTIME: OnceLock<Runtime> = OnceLock::new();

pub fn set_runtime(package_env: PackageEnv, probe: Probe) {
    let _ = RUNTIME.set(Runtime { package_env, probe });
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
        use std::time::Duration;

        let (events, _keep, mut frames) = Events::capture();
        bind(&Call {
            events: events.clone(),
            scope: Scope::detached(),
            params: serde_json::value::to_raw_value(&json!({"bridgeDir":"bridge"})).unwrap(),
            bin: None,
        })
        .unwrap();
        set_runtime(
            |bin, _| Some(bin.to_owned()),
            || Box::pin(async { Err(Fault::new("omp_unavailable", "not installed")) }),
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

    #[test]
    fn only_the_edge_to_usable_wakes_tabs_and_reports_refused_readers() {
        let mut state = Availability::default();
        let present = Installation::Present(Some("omp".into()));
        assert_eq!(state.observe(Installation::Unknown), None);
        assert_eq!(state.observe(present.clone()), Some(false));
        assert_eq!(state.observe(present.clone()), None);
        assert_eq!(state.observe(Installation::Missing), None);
        assert_eq!(state.observe(present.clone()), Some(true));
        assert_eq!(state.observe(Installation::Unknown), None);
        state.refused = true;
        assert_eq!(state.observe(present.clone()), Some(true));
        assert_eq!(state.observe(Installation::Unknown), None);
        assert_eq!(state.observe(present), Some(false));
    }
}
