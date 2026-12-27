//! What the connection card reads and starts in the core itself (was main's `GithubAuthDeps` in
//! `src/main/github-auth/ipc.ts`): gh and a usable git found along the spawn PATH (`tools.findBin`), their runners
//! (`ghRunner`), the sign-in terminal's environment (`tools.spawnEnvOver`), the home folder, and setup's gh item for a
//! sign-in that finds gh missing (`setup.installForConnection`). `momo-core` installs the parts that live above this
//! crate (`server::registry`); unset, nothing is found and nothing installs.
use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::OnceLock;

use serde_json::Value;

use crate::run::Runner;
use crate::server::Fault;

pub type Found = Pin<Box<dyn Future<Output = Option<String>> + Send>>;
pub type Installed = Pin<Box<dyn Future<Output = Result<Value, Fault>> + Send>>;

/// The core's side of the card's tools.
#[derive(Clone, Copy)]
pub struct Natives {
    /// Share state with the shell and the paired router after its grant checks.
    pub broadcast: fn(&str, Value),
    /// Wake work waiting for a fresh, successful GitHub sign-in check.
    pub authenticated: fn(),
    /// gh along the spawn PATH, then in Homebrew's bin dirs (`resolveBin("gh")`).
    pub find_gh: fn() -> Found,
    /// git the same way, unless it is macOS's `/usr/bin/git` stub without the Command Line Tools (`usableGit`).
    pub find_git: fn() -> Found,
    /// Setup's gh item installed now; answers the item's `SetupItemState` once the attempt ended.
    pub install_gh: fn() -> Installed,
}

static NATIVES: OnceLock<Natives> = OnceLock::new();

/// Installs the core's side (once; a later call keeps the first).
pub fn install(natives: Natives) {
    let _ = NATIVES.set(natives);
}

pub(super) fn broadcast(channel: &str, state: Value) {
    let send = NATIVES
        .get()
        .map_or(crate::ipc::pages::broadcast as fn(&str, Value), |n| {
            n.broadcast
        });
    send(channel, state);
}

pub(super) fn authenticated() {
    if let Some(natives) = NATIVES.get() {
        (natives.authenticated)();
    }
}

pub(super) async fn find_gh() -> Option<String> {
    match NATIVES.get() {
        Some(natives) => (natives.find_gh)().await,
        None => None,
    }
}

/// A background read or native PR operation uses the same lookup, non-interactive
/// environment and telemetry policy as the connection card.
pub async fn default_runner() -> Option<Runner> {
    find_gh().await.map(runner)
}

pub(super) async fn find_git() -> Option<String> {
    match NATIVES.get() {
        Some(natives) => (natives.find_git)().await,
        None => None,
    }
}

/// The install's phase (`done`, `failed`, `cancelled`, …).
pub(super) async fn install_gh() -> Result<String, Fault> {
    let Some(natives) = NATIVES.get() else {
        return Err(Fault::new(
            "setup_unavailable",
            "Machine setup is not running",
        ));
    };
    let item = (natives.install_gh)().await?;
    Ok(item["phase"].as_str().unwrap_or_default().to_owned())
}

/// `exec.ts`'s `DEFAULT_TIMEOUT_MS` and `DEFAULT_MAX_BYTES`.
const TIMEOUT_MS: u64 = 60_000;
const MAX_BYTES: usize = 8 * 1024 * 1024;

/// `ghRunner(bin)`: gh's non-interactive variables over the core's spawn environment, `GH_TELEMETRY=false` unless
/// that environment sets it. The sign-in runs git the same way.
pub(super) fn runner(bin: String) -> Runner {
    let env = [
        ("GIT_OPTIONAL_LOCKS", "0"),
        ("GH_PROMPT_DISABLED", "1"),
        ("GH_NO_UPDATE_NOTIFIER", "1"),
        ("NO_COLOR", "1"),
    ];
    Runner {
        bin,
        args: Vec::new(),
        env: owned(&env),
        timeout_ms: TIMEOUT_MS,
        max_bytes: MAX_BYTES,
        spawn_env: true,
        env_defaults: owned(&[("GH_TELEMETRY", "false")]),
        env_unset: Vec::new(),
        below_normal: false,
    }
}

/// gh's browser launcher during sign-in: exits 0 and ignores the URL; the page opens it itself.
const NO_OP_BROWSER: &str = if cfg!(windows) {
    "cmd /c exit 0"
} else {
    "true"
};

/// The whole environment `gh auth login` runs with in the stock helper's terminal: the spawn environment with the
/// sign-in's variables over it (test switches dropped).
pub(super) async fn login_env() -> BTreeMap<String, String> {
    let own = owned(&[
        ("GIT_OPTIONAL_LOCKS", "0"),
        ("TERM", "xterm-256color"),
        ("GH_NO_UPDATE_NOTIFIER", "1"),
        ("GH_BROWSER", NO_OP_BROWSER),
        ("BROWSER", NO_OP_BROWSER),
    ]);
    crate::run::over_spawn_env(&own).await
}

/// The person's home: the working folder of the sign-in and of a bot's reply through its GitHub connector.
pub fn home() -> String {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var(var).unwrap_or_default()
}

fn owned(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_runner_is_gh_runner_over_the_spawn_environment() {
        let runner = runner("/opt/gh".into());
        assert_eq!(runner.bin, "/opt/gh");
        assert!(runner.spawn_env);
        assert_eq!(runner.env["GH_PROMPT_DISABLED"], "1");
        assert_eq!(runner.env["GIT_OPTIONAL_LOCKS"], "0");
        assert_eq!(runner.env_defaults["GH_TELEMETRY"], "false");
        assert_eq!((runner.timeout_ms, runner.max_bytes), (60_000, 8 << 20));
    }

    #[tokio::test]
    async fn the_login_environment_carries_the_no_op_browser() {
        let env = login_env().await;
        assert_eq!(env["TERM"], "xterm-256color");
        assert_eq!(env["GH_BROWSER"], NO_OP_BROWSER);
        assert_eq!(env["BROWSER"], NO_OP_BROWSER);
    }
}
