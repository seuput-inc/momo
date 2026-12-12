//! The desktop's current stock host and machine setup's admission decision. The desktop names one logical host;
//! its workers can be replaced under a live folder hold.
use super::{Launch, Worker, install_stamp};
use crate::server::{Call, Events, Fault, Reply};
use momo_base::relock::Relock;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::PathBuf;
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

/// The desktop host's name and the connection its workers start through (`terminal/`'s own requests), once main
/// has bound it to this core.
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
static PACKAGE_ENV: OnceLock<PackageEnv> = OnceLock::new();

pub fn set_package_env(resolve: PackageEnv) {
    let _ = PACKAGE_ENV.set(resolve);
}

/// Before setup's first detection main shares its profile-aware runtime probe with the first tab.
pub(super) fn detected(host: &str, probe_failed: bool) -> Option<Installed> {
    if host != DESKTOP {
        return None;
    }
    let mut state = AVAILABILITY.relock();
    if let Installation::Present(Some(bin)) = &state.install
        && let Some((_, app)) = CURRENT.relock().as_ref()
    {
        return Some(Installed {
            bin: bin.clone(),
            bridge_dir: app.bridge_dir.clone(),
            env: app.env.clone(),
        });
    }
    // The failed first probe and setup's usable edge can cross. Under the same lock, either
    // the new package satisfies this request or the next usable edge owes its readers a relist.
    state.refused |= probe_failed;
    None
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
        let root = PACKAGE_ENV
            .get()
            .and_then(|resolve| resolve(&omp.bin, &mut env))
            .ok_or_else(|| Fault::new("stock_launch", "Cannot locate omp package"))?;
        env.retain(|key, _| {
            !matches!(
                key.to_ascii_uppercase().as_str(),
                "MOMO_SOCKET"
                    | "MOMO_CONTROL_DIR"
                    | "MOMO_CONTROL_OFF"
                    | "MOMO_CLI_COMMAND"
                    | "MOMO_SESSION_LEASE"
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
