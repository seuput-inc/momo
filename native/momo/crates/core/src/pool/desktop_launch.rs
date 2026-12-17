//! The shell-owned pool supplies the same machine inputs that a hosted lane gets
//! from SidecarManager. No page can name a launcher, authority, bridge or policy.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde_json::{Value, json};

use super::desktop_control;
use super::state::R;
use crate::server::{Answer, Call, Events, Fault, Registry, Reply, Scope};
use crate::sidecar::{DesktopHost, LaunchInputs, LocalLane, Plan, PoolLaunch};
use crate::tools::ipc::{self as tools, SystemOmp};

const MINIMUM: &str = include_str!("../../../../../../src/shared/omp-minimum.json");
const INSTALL_HINT: &str = "Momo's machine setup installs the omp package on its own.";

// Reuse the registered native probes and the stock worker's lease polling transaction.
// This table is private to the launch owner and never admits a page-supplied method.
static PROBES: LazyLock<Registry> = LazyLock::new(|| {
    let mut registry = Registry::default();
    crate::tools::env::register(&mut registry);
    crate::setup::register(&mut registry);
    crate::models::register(&mut registry);
    crate::omp::register(&mut registry);
    crate::stock::register(&mut registry);
    crate::git::register(&mut registry);
    crate::gh::register(&mut registry);
    crate::glab::register(&mut registry);
    crate::web_peek::register(&mut registry);
    crate::transcription_target::register(&mut registry);
    crate::remotebytes::register(&mut registry);
    crate::sidecar::register(&mut registry);
    crate::fs::register(&mut registry);
    crate::archive::register(&mut registry);
    crate::ext::register(&mut registry);
    crate::procs::register(&mut registry);
    crate::disk::register(&mut registry);
    crate::agent::prompt_history::register(&mut registry);
    registry
});

#[cfg(test)]
pub(super) fn registered(method: &str) -> bool {
    PROBES.get(method).is_some()
}

pub(super) async fn request(method: &'static str, params: Value, bin: Option<Vec<u8>>) -> R<Reply> {
    let (_, events) = crate::stock::desktop()
        .ok_or_else(|| Fault::new("no_instance", "The desktop is not connected"))?;
    request_with(events, method, params, bin).await
}
pub(super) async fn request_with(
    events: Events,
    method: &'static str,
    params: Value,
    bin: Option<Vec<u8>>,
) -> R<Reply> {
    scoped(events, method, params, bin, Scope::detached()).await
}
pub(super) async fn scoped(
    events: Events,
    method: &'static str,
    params: Value,
    bin: Option<Vec<u8>>,
    scope: Scope,
) -> R<Reply> {
    let handler = PROBES.get(method).ok_or_else(|| Fault::internal(method))?;
    handler(Call {
        params: serde_json::value::to_raw_value(&params).map_err(Fault::internal)?,
        scope,
        events,
        bin,
    })
    .await
}

pub(super) async fn probe(method: &'static str, params: Value) -> R<Value> {
    let result = request(method, params, None).await?;
    serde_json::from_str(result.result.get()).map_err(Fault::internal)
}

fn resolution(bin: &str, mut probe: Value) -> Value {
    let version = probe["version"].as_str().unwrap_or_default();
    let detail = probe["detail"].as_str().unwrap_or_default();
    let minimum = MINIMUM.trim().trim_matches('"');
    let error = match probe["kind"].as_str() {
        Some("usable") => return json!({"ok":true,"runtime":{"bin":bin,"version":version}}),
        Some("too-old") => {
            let text = format!(
                "omp {version} is too old; this GUI needs omp {minimum} or newer. Momo updates it on its own."
            );
            probe["minimum"] = json!(minimum);
            text
        }
        Some("bun-too-old") => format!(
            "omp at {bin} needs Bun {} or newer, but {} is {}. Momo's machine setup upgrades Bun on its own.",
            probe["minimum"].as_str().unwrap_or_default(),
            probe["bun"].as_str().unwrap_or_default(),
            probe["bunVersion"].as_str().unwrap_or_default()
        ),
        Some("failed-version") => {
            let suffix = if detail.is_empty() {
                String::new()
            } else {
                format!(": {detail}")
            };
            probe["kind"] = json!("cannot-run");
            format!("omp at {bin} failed `omp --version`{suffix}. {INSTALL_HINT}")
        }
        _ => format!("omp at {bin} could not run: {detail}"),
    };
    probe["bin"] = json!(bin);
    json!({"ok":false,"error":error,"reason":probe})
}

/// Setup and the first stock lane share the same desktop ask. A CLI-only
/// profile may locate a package but must never execute it for a probe.
pub(super) async fn resolve(fresh: bool) -> R<Value> {
    // The first restore can open many tabs before setup has recorded verified_omp.
    // Serialize that first probe and keep only a usable answer for this profile.
    static VERIFIED: tokio::sync::Mutex<Option<(PathBuf, Value)>> =
        tokio::sync::Mutex::const_new(None);
    let mut verified = VERIFIED.lock().await;
    let profile = crate::accounts::shared_registry().user_data().to_owned();
    let enabled = tools::omp_enabled(Some(profile.clone())).await?;
    if !fresh
        && enabled
        && let Some((owner, answer)) = verified.as_ref()
        && owner == &profile
    {
        return Ok(answer.clone());
    }
    verified.take();
    let answer = installed(enabled).await?;
    if enabled && answer["ok"] == true {
        *verified = Some((profile, answer.clone()));
    }
    Ok(answer)
}

async fn installed(enabled: bool) -> R<Value> {
    let bins: Vec<String> = if let Ok(path) = std::env::var("MOMO_OMP")
        && !path.is_empty()
    {
        if !tokio::fs::try_exists(&path).await.unwrap_or(false) {
            return Ok(
                json!({"ok":false,"error":format!("MOMO_OMP points at a missing file ({path})."),
                "reason":{"kind":"override-missing","path":path}}),
            );
        }
        vec![path]
    } else {
        serde_json::from_value(probe("tools.ompCandidates", json!({})).await?)
            .map_err(Fault::internal)?
    };
    let Some(first) = bins.first() else {
        return Ok(
            json!({"ok":false,"error":format!("omp not found. {INSTALL_HINT}"),"reason":{"kind":"not-found"}}),
        );
    };
    if !enabled {
        return Ok(json!({"ok":true,"runtime":{"bin":first}}));
    }
    let mut refusal = None;
    let mut remaining = bins.as_slice();
    while !remaining.is_empty() {
        let skipped = probe(
            "setup.firstPackageCandidate",
            json!({"files":remaining,"windows":cfg!(windows)}),
        )
        .await?
        .as_u64()
        .ok_or_else(|| Fault::internal("Invalid launcher probe"))? as usize;
        let Some(bin) = remaining.get(skipped) else {
            break;
        };
        let launcher = bin.clone();
        let minimum = tokio::task::spawn_blocking(move || {
            use crate::tools::setup::paths::{omp_bun_minimum, omp_package_root};
            omp_bun_minimum(omp_package_root(&launcher).as_deref())
        })
        .await
        .map_err(Fault::internal)?;
        let cwd = std::env::current_dir().map_err(Fault::internal)?;
        let env = crate::run::spawn_env_base().await;
        let result = probe(
            "setup.probeOmp",
            json!({"bin":bin, "cwd":cwd, "env":env,
            "minimum":MINIMUM.trim().trim_matches('"'),"bunMinimum":minimum}),
        )
        .await?;
        let answer = resolution(bin, result);
        if answer["ok"] == true {
            return Ok(answer);
        }
        let old = answer["reason"]["kind"] == "too-old";
        refusal.get_or_insert(answer);
        if !old {
            break;
        }
        remaining = &remaining[skipped + 1..];
    }
    Ok(refusal.unwrap_or_else(||json!({"ok":false,"reason":{"kind":"compiled","bin":first},
        "error":format!("omp at {first} is a compiled build, which Momo cannot load its bridge into. {INSTALL_HINT}")})))
}

struct Host {
    tag: String,
    bridge: PathBuf,
    prefs: String,
    effort: Option<String>,
    bot: bool,
}

pub(super) fn open(
    launch: PoolLaunch,
    events: Events,
    bridge: PathBuf,
    tag: String,
) -> R<(LocalLane, Answer)> {
    let (file, effort, bot) = launch.desktop_inputs();
    let host = Host {
        tag,
        bridge,
        bot,
        prefs: file
            .ok_or_else(|| Fault::new("no_profile", "No desktop preferences"))?
            .to_owned(),
        effort: effort.map(str::to_owned),
    };
    launch.open_desktop(events, Arc::new(host))
}

async fn wait_free(file: &str, bot: bool) -> R<bool> {
    let data = serde_json::to_vec(&json!({"sessionPath":file,
        "sessionsRoot":crate::fs::path::omp_agent_dir().join("sessions"), "requireFreeLease":bot}))
    .map_err(Fault::internal)?;
    let started = crate::clock::now_ms();
    loop {
        let result = request("stock.request",json!({
            "host":"desktop", "method":"sessions.owned", "timeoutMs":30000, "pollStartedMs":started
        }),Some(data.clone())).await?;
        match serde_json::from_slice::<Value>(result.bin.as_deref().unwrap_or_default())
            .map_err(Fault::internal)?
        {
            word if word == "free" => return Ok(true),
            word if word == "owned" => return Ok(false),
            delay => {
                tokio::time::sleep(Duration::from_millis(
                    delay
                        .as_u64()
                        .ok_or_else(|| Fault::internal("Invalid lease poll"))?,
                ))
                .await
            }
        }
    }
}

fn profile_flags(prefs: &str, cwd: &str) -> R<Vec<String>> {
    let params = serde_json::value::to_raw_value(&json!({"file":prefs,"cwd":cwd}))
        .map_err(Fault::internal)?;
    let crate::hub::Outcome::Now(answer) = (crate::prefs::KIND.call)(0, "launchFlags", &params)
    else {
        return Err(Fault::internal("The launch profile was not available"));
    };
    // Only flags synthesized from validated fields reach this launch. A prompt or
    // path may literally be "--session"; stock consumes that as opaque data.
    let flags: Vec<String> = serde_json::from_value(answer?).map_err(Fault::internal)?;
    let mut checked = Vec::new();
    let mut iter = flags.into_iter();
    while let Some(flag) = iter.next() {
        match flag.as_str() {
            "--no-rules" | "--no-lsp" => checked.push(flag),
            "--system-prompt"
            | "--append-system-prompt"
            | "--add-dir"
            | "--tools"
            | "--session-dir"
            | "--config"
            | "--profile" => {
                let value = iter
                    .next()
                    .ok_or_else(|| Fault::internal("Missing profile value"))?;
                // The stock parser can treat a leading dash as a new option on --profile.
                if flag != "--profile" || !value.starts_with('-') {
                    checked.extend([flag, value]);
                }
            }
            _ => return Err(Fault::internal("Unknown launch profile option")),
        }
    }
    Ok(checked)
}

type Env = BTreeMap<String, String>;

fn session_env(profile: &Path, prefs: &Value, suppressed: bool) -> Env {
    let switched = |on: bool| if on { "1" } else { "0" }.to_owned();
    let path = |file: &str| profile.join(file).to_string_lossy().into_owned();
    let mut vars = Env::from([
        ("MOMO_NEXT_PROMPT".into(),json!({"suggestions":prefs["nextPromptSuggestions"]!=false,"inline":prefs["nextPromptInline"]!=false}).to_string()),
        ("MOMO_AUTO_TITLE".into(),json!({"enabled":prefs["autoTitle"]!=false,"evolve":prefs["autoTitleEvolve"]!=false,"suppressed":suppressed}).to_string()),
        ("MOMO_JUDGE_ASSIST".into(),switched(prefs["judgeAssist"]!=false)),
        ("MOMO_CREDIT_SPEND".into(),switched(prefs["creditSpend"]==true)),
        ("MOMO_ACCOUNT_ROTATION".into(),crate::accounts::RotationStrategy::from_pref(prefs.get("accountRotation")).as_str().into()),
        ("MOMO_ACCOUNT_ROTATION_STATE".into(),path("account-rotation.json")),
        ("MOMO_MOMO_ROLES".into(),path("momo-roles.json")),
        ("MOMO_MEMORY".into(),profile.join("ai-memory").join("recall.json").to_string_lossy().into_owned()),
        ("PONYTAIL_DEFAULT_MODE".into(),"full".into()),
    ]);
    // Stock already defaults to yolo. Only pass a stricter host choice to an unconfigured
    // OMP session. A CLI flag would also mask later writes in the same session.
    if let Some(mode @ ("write" | "always-ask" | "always-ask-cached")) =
        prefs[momo_base::paths::APPROVAL_MODE_PREF].as_str()
    {
        vars.insert("MOMO_APPROVAL_MODE".into(), mode.into());
    }
    if let Some(mode @ ("solo" | "assisted" | "collaborative" | "swarm")) =
        prefs["delegationMode"].as_str()
    {
        vars.insert("MOMO_DELEGATION".into(), mode.into());
    }
    if let Some(
        language @ ("Korean"
        | "English"
        | "Japanese"
        | "Chinese (Simplified)"
        | "Chinese (Traditional)"
        | "Spanish"
        | "French"
        | "German"
        | "Portuguese"
        | "Vietnamese"),
    ) = prefs["replyLanguage"].as_str()
    {
        vars.insert("MOMO_REPLY_LANGUAGE".into(), language.into());
    }
    // As in normalizeUserProfile, only the two known profile fields can reach a child.
    let person = &prefs["userProfile"];
    let name = person["name"]
        .as_str()
        .filter(|name| !name.chars().any(char::is_control))
        .map(str::trim)
        .filter(|name| name.encode_utf16().count() <= 64)
        .unwrap_or_default();
    let experience = person["experience"]
        .as_str()
        .filter(|s| matches!(*s, "beginner" | "vibe-coder" | "junior" | "expert"));
    if !name.is_empty() || experience.is_some() {
        vars.insert(
            "MOMO_USER_PROFILE".into(),
            json!({"name":name,"experience":experience}).to_string(),
        );
    }
    vars
}

const OPTIONAL_PACKS: [&str; 2] = ["pstack", "ecc"];

// The native hub and launch flags follow the updater's choice of active copy.
fn extension_packs(builtin: &Path, profile: &Path, prefs: &Value) -> Vec<(&'static str, PathBuf)> {
    let packs = crate::ext::builtin_packs::discover(builtin, Some(profile));
    OPTIONAL_PACKS
        .into_iter()
        .filter(|name| prefs[*name] != false)
        .chain(["formal", "interfaces", "matt", "ponytail"])
        .map(|name| {
            let dir = packs
                .iter()
                .find(|p| p.id == name)
                .map_or_else(|| builtin.join(name), |p| PathBuf::from(&p.active_dir));
            (name, dir)
        })
        .collect()
}

pub(super) fn builtin_skill_dirs(builtin: &Path, profile: &Path) -> Vec<(&'static str, PathBuf)> {
    let mut dirs = vec![("skills", builtin.join("skills"))];
    let Ok(prefs) = crate::prefs::store(&profile.join("prefs.json").to_string_lossy()) else {
        return dirs;
    };
    dirs.extend(
        extension_packs(builtin, profile, &Value::Object(prefs))
            .into_iter()
            .map(|(name, dir)| (name, dir.join("skills"))),
    );
    dirs
}

fn extensions(builtin: &Path, profile: &Path, prefs: &Value, env: &mut Env) -> Vec<String> {
    let packs = extension_packs(builtin, profile, prefs);
    for name in OPTIONAL_PACKS {
        let active = packs.iter().any(|(id, _)| *id == name);
        env.insert(
            format!("MOMO_{}", name.to_uppercase()),
            if active { "1" } else { "0" }.into(),
        );
    }
    let mut flags = Vec::new();
    let mut mount = |folder: PathBuf| {
        flags.extend(["-e".into(), folder.to_string_lossy().into_owned()]);
    };
    for (name, dir) in packs {
        if name == "ponytail" {
            if dir != builtin.join(name) {
                env.insert(
                    "MOMO_PONYTAIL_DIR".into(),
                    dir.join("skills").to_string_lossy().into_owned(),
                );
            }
            mount(builtin.with_file_name("gui-bridge").join("ponytail.ts"));
        } else {
            mount(dir);
        }
    }
    flags
}

async fn computer(env: &mut Env, flags: &mut Vec<String>, builtin: &Path, prefs: &Value) {
    if prefs["computerUse"] == "builtin" {
        env.insert("MOMO_COMPUTER_USE".into(), "builtin".into());
        return;
    }
    let Some(sources) = crate::prefs::ipc::desktop_sources() else {
        return;
    };
    let path = crate::tools::setup::paths::managed_agent_desktop(cfg!(windows), &sources.tools_dir);
    let found = probe(
        "setup.pickAgentDesktop",
        json!({
            "platform":if cfg!(windows) {"win32"} else {"darwin"},
            "bundleDir":sources.bundle_dir,"minimum":sources.minimum,
            "managed":{"path":path,"cwd":sources.cwd,"env":crate::run::spawn_env_base().await}
        }),
    )
    .await
    .unwrap_or_default();
    if let Some(path) = found["path"].as_str() {
        env.insert("MOMO_AGENT_DESKTOP".into(), path.to_owned());
        env.insert("MOMO_COMPUTER_USE".into(), "agent-desktop".into());
        flags.extend([
            "-e".into(),
            builtin.join("agent-desktop").to_string_lossy().into_owned(),
        ]);
    } else {
        env.insert("MOMO_COMPUTER_USE".into(), "missing".into());
    }
}

impl Host {
    async fn runtime(&self) -> R<SystemOmp> {
        tokio::time::timeout(Duration::from_secs(45), tools::system_omp())
            .await
            .map_err(|_| Fault::new("omp_timeout", "omp was not found within 45 s"))?
    }

    async fn prepare(
        &self,
        cwd: String,
        address: Option<String>,
        account: Option<String>,
        no_title: Option<String>,
    ) -> R<(LaunchInputs, Value)> {
        let address = address.ok_or_else(|| Fault::internal("No session bridge"))?;
        let prefs = self.prefs.clone();
        let profile = Path::new(&prefs)
            .parent()
            .ok_or_else(|| Fault::internal("No desktop profile"))?
            .to_owned();
        let builtin = self.bridge.with_file_name("momo-builtin");
        let directory = builtin.clone();
        let folder = cwd.clone();
        let (runtime, mut proxy, settings) = tokio::join!(
            self.runtime(),
            tools::omp_own_env(),
            tokio::task::spawn_blocking(move || {
                let values = Value::Object(crate::prefs::store(&prefs)?);
                let (browser, folders) =
                    crate::sidecar::launch_browser(values.get("defaultBrowser"));
                let mut env = session_env(
                    &profile,
                    &values,
                    no_title.is_some_and(|v| !v.is_empty() && v != "0"),
                );
                env.insert("MOMO_BROWSER".into(), browser);
                let flags = extensions(&directory, &profile, &values, &mut env);
                // Re-read a bot's owner-authorized MCP scope on every spawn, before
                // the bridge can run even the first tool in the chat.
                let bot = crate::agentctl::service::instance(desktop_control::PORT)?
                    .bot_launch_for(&folder);
                env.extend(
                    serde_json::from_value::<Env>(bot["env"].clone()).map_err(Fault::internal)?,
                );
                let mut tail: Vec<String> =
                    serde_json::from_value(bot["args"].clone()).map_err(Fault::internal)?;
                tail.extend(profile_flags(&prefs, &folder)?);
                Ok::<_, Fault>((env, folders, flags, tail, values))
            })
        );
        let (mut session, path_extra, packs, tail, prefs) = settings.map_err(Fault::internal)??;
        let runtime = runtime?;
        let mut flags = Vec::new();
        if prefs["agentControl"] != false {
            flags.extend(["-e".into(), builtin.to_string_lossy().into_owned()]);
        }
        computer(&mut session, &mut flags, &builtin, &prefs).await;
        flags.extend(packs);
        let (memory, env) = crate::hub::desktop::memory_launch(&cwd).await;
        session.extend(serde_json::from_value::<Env>(env).map_err(Fault::internal)?);
        flags.extend(memory);
        flags.extend(tail);
        session.insert("MOMO_BRIDGE".into(), address);
        session.insert(crate::procs::SESSION_TAG_ENV.into(), self.tag.clone());
        session.insert(
            "MOMO_GH_GUARD".into(),
            self.bridge.join("gh-bin").to_string_lossy().into_owned(),
        );
        if let Some(id) = account {
            session.insert("MOMO_ACCOUNT_ID".into(), id);
        }
        let control =
            serde_json::from_value(desktop_control::control_env()).map_err(Fault::internal)?;
        let own = crate::stock::desktop_env();
        // Only the selected proxy may be layered over the lane's sanitized
        // environment. Never restore inherited credentials or control tokens.
        proxy.retain(|key, value| own.get(key) != Some(value));
        let start = LaunchInputs {
            bin: runtime.bin,
            cwd,
            own,
            proxy,
            session,
            control,
            path_extra,
            bridge_dir: Some(self.bridge.to_string_lossy().into_owned()),
            model: None,
            effort: self.effort.clone(),
            flags,
        };
        Ok((start, desktop_control::host_tools()))
    }
}

fn failed_model(stderr: &str) -> Option<String> {
    // As in src/shared/model-restore.ts, skip a template echoed by Bun.
    stderr
        .match_indices("Could not restore model ")
        .find_map(|(at, prefix)| {
            let model = stderr[at + prefix.len()..]
                .split(|c: char| !c.is_ascii_alphanumeric() && !"_./:@+-".contains(c))
                .next()?
                .trim_end_matches(['.', ':']);
            (!model.is_empty()).then(|| model.to_owned())
        })
}

fn lacks_model(stderr: &str) -> bool {
    [
        "No model available",
        "No models available",
        "No default model selected",
    ]
    .iter()
    .any(|word| {
        stderr.match_indices(word).any(|(at, _)| {
            stderr[at + word.len()..]
                .chars()
                .next()
                .is_none_or(|c| !c.is_ascii_alphanumeric() && c != '_')
        })
    }) || stderr.contains("Set an API key environment variable:")
}

impl DesktopHost for Host {
    fn resolve(&self, session: Option<String>) -> BoxFuture<'_, R<bool>> {
        Box::pin(async move {
            let omp = self.runtime().await?;
            // A first tab can be the first probe. Bind stock's worker launch
            // before a resume asks it to read the journal's lease.
            crate::stock::observe_install(crate::stock::Installation::Present(Some(omp.bin)));
            match session {
                Some(path) => Ok(self.free(path).await),
                None => Ok(true),
            }
        })
    }

    fn free(&self, session: String) -> BoxFuture<'_, bool> {
        Box::pin(async move {
            match wait_free(&session, self.bot).await {
                Ok(free) => free,
                Err(error) => {
                    eprintln!("momo-core: session ownership unknown: {}", error.message);
                    if self.bot {
                        // A failed probe cannot authorize launching a bot on a journal.
                        tokio::time::sleep(Duration::from_secs(2)).await;
                    }
                    !self.bot
                }
            }
        })
    }

    fn launch(
        &self,
        cwd: String,
        address: Option<String>,
        account: Option<String>,
        shell_no_title: Option<String>,
    ) -> BoxFuture<'_, R<(LaunchInputs, Value)>> {
        Box::pin(self.prepare(cwd, address, account, shell_no_title))
    }

    fn exit_plan(&self, stderr: String, fallback: bool, boot: bool) -> BoxFuture<'_, Plan> {
        Box::pin(async move {
            if !fallback && let Some(fallback) = failed_model(&stderr) {
                return Plan::Fallback { fallback };
            }
            if !boot
                && lacks_model(&stderr)
                && let Ok(omp) = self.runtime().await
            {
                let selector = probe("models.bootSelector",json!({
                    "bin":omp.bin,"version":omp.version,"bridgeDir":self.bridge,"env":crate::stock::desktop_env()
                })).await.unwrap_or_default();
                return Plan::BootModel {
                    boot_model: selector["selector"]
                        .as_str()
                        .unwrap_or("anthropic/claude-sonnet-4-5")
                        .into(),
                };
            }
            Plan::Word("restart".to_owned())
        })
    }

    fn log(&self, pid: u32, spawned: u64) -> BoxFuture<'_, Vec<String>> {
        Box::pin(async move {
            let date = |ms: u64| {
                crate::sys::local_day((ms / 1000) as i64)
                    .map(|(y, m, d)| format!("{y:04}-{m:02}-{d:02}"))
                    .unwrap_or_default()
            };
            probe(
                "omp.logTail",
                json!({
                    "pid":pid, "today":date(crate::clock::wall_ms()),"spawnDay":date(spawned),
                    "logsDir":crate::fs::path::omp_agent_dir().with_file_name("logs")
                }),
            )
            .await
            .ok()
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_skill_dirs_follow_pack_updates_and_live_preferences() {
        use crate::ext::builtin_packs::{PackFile, PackManifest, sha256_hex, stage_and_install};

        let builtin =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../resources/momo-builtin");
        let profile = tempfile::tempdir().unwrap();
        let profile = profile.path();
        let read = || {
            builtin_skill_dirs(&builtin, profile)
                .into_iter()
                .collect::<BTreeMap<_, _>>()
        };
        let file = profile.join("prefs.json");
        let file = file.to_str().unwrap();
        let rel = "skills/ponytail/SKILL.md";
        let bytes = b"---\nname: ponytail\n---\nUpdated".to_vec();
        let manifest = PackManifest {
            commit: "newer".into(),
            version: "9999.0.0".into(),
            files: BTreeMap::from([(rel.into(), sha256_hex(&bytes))]),
            ..PackManifest::default()
        };
        let updated = stage_and_install(
            profile,
            "ponytail",
            "baseline",
            &manifest,
            &BTreeMap::from([(
                rel.into(),
                PackFile {
                    bytes,
                    executable: false,
                },
            )]),
        )
        .unwrap()
        .join("skills");
        let all = read();
        assert_eq!(all.get("ponytail"), Some(&updated));
        assert_eq!(all["skills"], builtin.join("skills"));
        for name in ["formal", "pstack", "ecc", "matt", "interfaces"] {
            assert_eq!(all[name], builtin.join(name).join("skills"));
        }
        let mut env = Env::new();
        let flags = extensions(&builtin, profile, &json!({}), &mut env);
        assert_eq!(env["MOMO_PONYTAIL_DIR"], updated.to_string_lossy());
        assert_eq!(
            flags.last().unwrap(),
            &builtin
                .with_file_name("gui-bridge")
                .join("ponytail.ts")
                .to_string_lossy()
        );
        assert_eq!(flags.len(), 12);
        crate::prefs::set(file, "pstack", json!(false)).unwrap();
        assert!(!read().contains_key("pstack"));
        assert!(read().contains_key("ecc"));
        crate::prefs::set(file, "ecc", json!(false)).unwrap();
        let filtered = read();
        assert_eq!(filtered.len(), 5);
        assert!(!filtered.contains_key("ecc"));
        let prefs = Value::Object(crate::prefs::store(file).unwrap());
        let flags = extensions(&builtin, profile, &prefs, &mut env);
        assert_eq!(flags.len(), 8);
        assert_eq!(env["MOMO_PSTACK"], "0");
        assert_eq!(env["MOMO_ECC"], "0");
        crate::prefs::flush(Duration::from_secs(2));
    }

    #[test]
    fn setup_and_stock_use_the_same_complete_package_probe() {
        let bin = "/tools/omp";
        let version = MINIMUM.trim().trim_matches('"');
        let ok = resolution(bin, json!({"kind":"usable","version":version}));
        assert_eq!(
            ok,
            json!({"ok":true,"runtime":{"bin":bin,"version":version}})
        );
        let old = resolution(bin, json!({"kind":"too-old","version":"18.1.0"}));
        assert_eq!(
            old["reason"],
            json!({"kind":"too-old","version":"18.1.0","bin":bin,"minimum":version})
        );
        let broken = resolution(
            bin,
            json!({"kind":"failed-version","detail":"broken launcher"}),
        );
        assert_eq!(broken["ok"], false);
        assert_eq!(broken["reason"]["kind"], "cannot-run");
        assert_eq!(broken["reason"]["detail"], "broken launcher");
    }

    #[test]
    fn restored_and_unconfigured_sessions_have_distinct_one_shot_rescues() {
        let log = "Could not restore model ${source}\nCould not restore model lab/org-demo:x+v2...";
        assert_eq!(failed_model(log).as_deref(), Some("lab/org-demo:x+v2"));
        assert!(failed_model("Could not restore model ${source}").is_none());
        assert!(lacks_model("\x1b[31mNo default model selected."));
        assert!(lacks_model("No model available matching enabledModels"));
        assert!(lacks_model("Set an API key environment variable:"));
        assert!(!lacks_model("No models availableHere"));
        assert!(!lacks_model("Cannot open session"));
    }

    #[test]
    fn spawn_preferences_are_read_from_the_bound_profile_and_credit_use_defaults_off() {
        let profile = Path::new("profile");
        let env = session_env(profile, &json!({}), false);
        assert_eq!(env["MOMO_CREDIT_SPEND"], "0");
        assert_eq!(env["MOMO_ACCOUNT_ROTATION"], "quota");
        assert!(!env.contains_key("MOMO_ACCOUNT_ID"));
        assert!(!env.contains_key("MOMO_BRIDGE"));
        let env = session_env(
            profile,
            &json!({"nextPromptInline":false,"autoTitleEvolve":false,
            "userProfile":{"name":"  Reader  ","experience":"unknown","extra":"private"},
            "replyLanguage":"Korean","delegationMode":"solo","accountRotation":"even","creditSpend":true}),
            true,
        );
        assert_eq!(env["MOMO_REPLY_LANGUAGE"], "Korean");
        assert_eq!(env["MOMO_DELEGATION"], "solo");
        assert_eq!(env["MOMO_ACCOUNT_ROTATION"], "drain");
        assert_eq!(env["MOMO_CREDIT_SPEND"], "1");
        assert_eq!(
            serde_json::from_str::<Value>(&env["MOMO_USER_PROFILE"]).unwrap(),
            json!({"name":"Reader","experience":null})
        );
        assert_eq!(
            serde_json::from_str::<Value>(&env["MOMO_AUTO_TITLE"]).unwrap(),
            json!({"enabled":true,"evolve":false,"suppressed":true})
        );
        assert_eq!(
            serde_json::from_str::<Value>(&env["MOMO_NEXT_PROMPT"]).unwrap(),
            json!({"suggestions":true,"inline":false})
        );
    }

    #[test]
    fn approval_default_is_stock_full_access_unless_the_host_chose_a_stricter_mode() {
        for mode in [
            "default",
            "yolo",
            "write",
            "always-ask",
            "always-ask-cached",
        ] {
            let env = session_env(
                Path::new("profile"),
                &json!({"agentApprovalMode":mode,"approvalMode":"write"}),
                false,
            );
            assert_eq!(
                env.get("MOMO_APPROVAL_MODE").map(String::as_str),
                (!matches!(mode, "default" | "yolo")).then_some(mode)
            );
        }
        assert!(
            !session_env(Path::new("profile"), &json!({}), false)
                .contains_key("MOMO_APPROVAL_MODE")
        );
    }

    #[test]
    fn profile_arguments_cannot_replace_the_launcher_or_journal() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("prefs.json");
        let file = file.to_str().unwrap();
        let cwd = dir.path().to_str().unwrap();
        let saved = json!({"launchProfiles": {
            (cwd): {"systemPrompt":"--session","noLsp":true,"profile":"--mode=print","--session":"/other"}
        }});
        std::fs::write(file, saved.to_string()).unwrap();
        assert_eq!(
            profile_flags(file, cwd).unwrap(),
            ["--system-prompt", "--session", "--no-lsp"]
        );
    }
}
