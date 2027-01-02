//! The schedules engine owns timers, journal recovery and admission. This client
//! supplies the account and launch details at firing time and joins each run.
use super::*;
use crate::accounts::{AccountModelRef, AccountStatus, OrchestrationConfig, RegisteredAccount};
use crate::agent::BackendId;
use crate::agentctl::service::{AgentControl, host::Deadline};
use crate::remote::quota::{self, Which};
use momo_base::run::Runner;
use std::collections::HashMap;
use tokio::sync::{RwLock, oneshot};

const SERVICE: &str = "desktop";

#[derive(Default)]
pub(super) struct Runs {
    // A short-lived child can exit even before launch returns. Register the
    // receiver before dispatch, then report started before consuming its reply.
    active: Mutex<HashMap<String, Active>>,
    refunds: Mutex<HashMap<u64, Charge>>,
    dispatch: RwLock<()>,
    observers: Mutex<HashMap<u64, Value>>,
}

struct Active {
    end: oneshot::Sender<Value>,
    wake: Option<AgentControl>,
}

struct Charge {
    device: String,
    reservation: String,
}

impl Charge {
    fn refund(self, profile: &Path) {
        let _ = quota::refund(profile, Which::Peers, &self.device, &self.reservation);
    }
}

/// AgentControl and the scheduler use separate event streams. Accept only
/// completions from the shell generation that opened this desktop.
pub(crate) fn wake_done(args: &Value) {
    let svc = active();
    if let Some(svc) = svc
        && let Some(control) = svc.control()
    {
        svc.runs.finish(
            json!({"run":args["runId"],"code":args["code"],"error":args["error"]}),
            Some(control.host.port().id()),
        );
    }
}

impl Runs {
    fn finish(&self, data: Value, port: Option<u64>) {
        let Some(run) = data["run"].as_str() else {
            return;
        };
        let mut running = self.active.relock();
        if let Some(active) = running.get(run)
            && active.wake.as_ref().map(|ctrl| ctrl.host.port().id()) == port
            && let Some(active) = running.remove(run)
        {
            let _ = active.end.send(data);
        }
    }

    pub(super) async fn stop(&self, svc: &Services) {
        // No launcher may publish a new supervisor after the stop sweep.
        let _guard = self.dispatch.write().await;
        let active = std::mem::take(&mut *self.active.relock());
        for (run, active) in active {
            svc.stop_run(&run, active.wake).await;
        }
        momo_base::git::admission::close_all(&svc.events);
    }
}

/// Called in announcement order with the pool's snapshot for this activity.
/// The engine rejects a notice if its observer was replaced in the meantime.
pub(crate) async fn routine_activity(activity: Value, tab: Value) {
    let Some(svc) = ACTIVE
        .relock()
        .as_ref()
        .map(|desktop| desktop.services.clone())
    else {
        return;
    };
    if svc.scope.cancelled()
        || !matches!(activity["type"].as_str(), Some("busy" | "idle" | "ask"))
        || !tab["device"].is_null()
    {
        return;
    }
    let tokens: Vec<_> = svc.runs.observers.relock().values().cloned().collect();
    for token in tokens {
        let _ = svc
            .call(
                "schedules.routineActivity",
                json!({"service":SERVICE,"token":token,"activity":activity,"tab":tab}),
            )
            .await;
    }
}

/// The owner typed `text` in `session`. The engine posts it when that is a Slack thread's chat set to post, and the
/// chat's card shows what became of it. A bot's home chat is private: nothing typed there gets this far.
pub(crate) async fn mirror_typed(session: &str, text: &str) {
    let services = active().filter(|services| !services.scope.cancelled());
    if let Some(services) = services
        && mirrors(services.control().as_ref(), session)
    {
        let _ = services
            .call(
                "schedules.mirror",
                json!({"service":SERVICE,"session":session,"text":text}),
            )
            .await;
    }
}

/// Without the registry nobody can say whether `session` is a home chat, so nothing posts.
pub(crate) fn mirrors(control: Option<&AgentControl>, session: &str) -> bool {
    control.is_some_and(|control| !control.is_home_chat(session))
}

fn shell() -> Value {
    let (bin, args) = if cfg!(windows) {
        (
            std::env::var("ComSpec").unwrap_or_else(|_| "cmd.exe".to_owned()),
            vec!["/d", "/s", "/c"],
        )
    } else {
        ("/bin/sh".to_owned(), vec!["-c"])
    };
    json!({"bin":bin,"args":args,"env":{},"spawnEnv":true,"timeoutMs":60_000,"maxBytes":16*1024})
}

fn runner(r: Runner) -> Value {
    json!({"bin":r.bin,"args":r.args,"env":r.env,"timeoutMs":r.timeout_ms,"maxBytes":r.max_bytes,
        "spawnEnv":r.spawn_env,"envDefaults":r.env_defaults,"envUnset":r.env_unset})
}

async fn git() -> R<Value> {
    momo_base::git::project::default_git_runner()
        .await
        .map(runner)
        .ok_or_else(|| Fault::new("git_missing", "Git is not installed"))
}

impl Services {
    pub(super) async fn open_schedules(&self) -> R<Value> {
        let legacy_ids = self
            .control()
            .map(|control| control.bots().legacy_schedule_ids().to_vec())
            .unwrap_or_default();
        let state = self.call("schedules.open", json!({
            "legacyBotScheduleIds": legacy_ids,
            "service":SERVICE,"file":self.profile.join("schedules.json"),
            "logDir":self.profile.join("schedule-runs"),
            "tickMs":timing("MOMO_TEST_SCHEDULE_TICK_MS").unwrap_or(30_000),
            "minuteMs":timing("MOMO_TEST_SCHEDULE_MINUTE_MS").unwrap_or(60_000),
            "manual":false,"charges":true,"wakes":true,"shell":shell(),
            "limits":{"runsKept":200,"runsPerSchedule":20,"onceDoneKept":20,"chainLimit":10,"agentPrefix":"[agent] "},
        })).await?;
        let mut opts = json!({"service":SERVICE,"file":self.profile.join("routine-marks.json")});
        if let Some(ms) = timing("MOMO_TEST_EMAIL_POLL_MS") {
            opts["timing"] = json!({"emailPollMs":ms});
        }
        self.call("schedules.routinesReady", opts).await?;
        Ok(state)
    }

    pub(super) fn schedule(self: &Arc<Self>, pending: &mut JoinSet<()>, name: &str, data: Value) {
        let svc = self.clone();
        match name {
            "schedules.launchEnded" => self.runs.finish(data, None),
            "schedules.stop" => {
                if let Some(run) = data["run"].as_str()
                    && let Some(wake) = self.runs.active.relock().get(run).map(|a| a.wake.clone())
                {
                    let run = run.to_owned();
                    pending.spawn(async move {
                        svc.stop_run(&run, wake).await;
                    });
                }
            }
            "schedules.note" | "schedules.result" => {
                pending.spawn(async move {
                    svc.deliver_result(&data).await;
                });
            }
            "schedules.routineLog" => {
                if let Some(message) = data["message"].as_str() {
                    eprintln!("momo-core: routine: {message}");
                }
            }
            "schedules.reserve" | "schedules.remember" => {
                let remember = name == "schedules.remember";
                pending.spawn(async move {
                    svc.reserve(data, remember).await;
                });
            }
            "schedules.refund" => {
                if let Some(id) = data["charge"].as_u64()
                    && let Some(charge) = self.runs.refunds.relock().remove(&id)
                {
                    charge.refund(&self.profile);
                }
            }
            "schedules.start" => {
                // A charge can admit one dispatch. Never refund an ambiguous
                // failure after the child may have consumed a model request.
                let charge = if let Some(id) = data["charge"].as_u64() {
                    let Some(charge) = self.runs.refunds.relock().remove(&id) else {
                        return;
                    };
                    Some(charge)
                } else {
                    None
                };
                pending.spawn(async move {
                    svc.start_run(data, charge).await;
                });
            }
            "schedules.routineSession" => {
                if let Some(generation) = data["token"]["generation"].as_u64() {
                    let mut observers = self.runs.observers.relock();
                    if data["on"] == true {
                        observers.insert(generation, data["token"].clone());
                    } else {
                        observers.remove(&generation);
                    }
                }
            }
            "schedules.routineAsk" => {
                pending.spawn(async move {
                    svc.routine_answer(&data).await;
                });
            }
            _ => {}
        }
    }

    async fn reserve(&self, data: Value, remember: bool) {
        let _guard = self.runs.dispatch.read().await;
        if self.scope.cancelled() {
            return;
        }
        let Some(ask) = data["ask"].as_u64() else {
            return;
        };
        let device = data["device"].as_str().unwrap_or_default();
        let reservation = data["reservationId"].as_str().unwrap_or_default();
        let mut reply = json!({"service":SERVICE,"ask":ask,"accepted":false});
        match quota::reserve(
            &self.profile,
            Which::Peers,
            device,
            reservation,
            u64::from(!remember),
        ) {
            Ok(result) if result["ok"] == true => {
                reply["accepted"] = json!(true);
                if !remember {
                    self.runs.refunds.relock().insert(
                        ask,
                        Charge {
                            device: device.to_owned(),
                            reservation: reservation.to_owned(),
                        },
                    );
                }
            }
            Ok(result) if !remember => {
                let reason = match result["refusal"].as_str() {
                    Some("duplicate") => "This model request was already reserved".to_owned(),
                    limit => format!(
                        "The daily {} limit of the device that saved this schedule is used up on this computer's models",
                        if limit == Some("requests") {
                            "request"
                        } else {
                            "token"
                        }
                    ),
                };
                reply["refused"] = json!(reason);
            }
            Ok(_) => {}
            Err(error) => reply["refused"] = json!(error.message),
        }
        let _ = self
            .call(
                if remember {
                    "schedules.remembered"
                } else {
                    "schedules.reserved"
                },
                reply,
            )
            .await;
    }

    async fn routine_answer(&self, data: &Value) {
        let mut reply = json!({"service":SERVICE,"token":data["token"],"ask":data["ask"]});
        let answer = match data["kind"].as_str() {
            Some("git") => git().await,
            Some("github") => Ok(
                json!({"runner":momo_base::gh::auth::natives::default_runner().await.map(runner),"home":std::env::home_dir().unwrap_or_default()}),
            ),
            _ => Err(Fault::new("routine_host", "Unknown routine host request")),
        };
        match answer {
            Ok(value) => reply["value"] = value,
            Err(error) => reply["error"] = json!(error.message),
        }
        let _ = self.call("schedules.routineAnswer", reply).await;
    }

    async fn start_run(&self, data: Value, charge: Option<Charge>) {
        let Some(run) = data["run"].as_str() else {
            return;
        };
        let outcome = self.dispatch_run(run, &data).await;
        let mut end = match outcome {
            Ok(ended) => ended,
            Err(error) => {
                if error.code == "schedule_not_dispatched"
                    && let Some(charge) = charge
                {
                    charge.refund(&self.profile);
                }
                json!({"run":run,"code":null,"error":error.message})
            }
        };
        if !self.scope.cancelled() {
            end["service"] = json!(SERVICE);
            let _ = self.call("schedules.ended", end).await;
        }
    }

    async fn dispatch_run(&self, run: &str, data: &Value) -> R<Value> {
        let launch = self
            .prepare_run(run, data)
            .await
            .map_err(|e| Fault::new("schedule_not_dispatched", e.message))?;
        let (tx, rx) = oneshot::channel();
        {
            let _guard = self.runs.dispatch.read().await;
            if self.scope.cancelled() {
                return Err(Fault::new("schedule_not_dispatched", "Momo is closing"));
            }
            self.runs.active.relock().insert(
                run.to_owned(),
                Active {
                    end: tx,
                    wake: launch.wake.clone(),
                },
            );
            if let Err(error) = self.call(launch.method, launch.params).await {
                self.runs.active.relock().remove(run);
                return Err(error);
            }
            if let Some(session) = launch.opened {
                let _ = self
                    .call(
                        "schedules.threadChat",
                        json!({"service":SERVICE,"run":run,"session":session}),
                    )
                    .await;
            }
            let _ = self
                .call("schedules.started", json!({"service":SERVICE,"run":run}))
                .await;
        }
        let mut end = if let Some(control) = launch.wake {
            tokio::select! {
                result=rx=>result.map_err(|_|Fault::cancelled())?,
                _=control.host.port().until_closed()=>{
                    self.runs.active.relock().remove(run);
                    return Err(Fault::new("control_closed","Agent control stopped during the scheduled turn"));
                }
            }
        } else {
            rx.await.map_err(|_| Fault::cancelled())?
        };
        if let Some(worktree) = launch.worktree {
            end["worktree"] = json!(worktree);
        }
        if let Some(usage) = launch.usage {
            tally(&mut end, &usage).await;
        }
        Ok(end)
    }
}

struct Launch {
    wake: Option<AgentControl>,
    method: &'static str,
    params: Value,
    worktree: Option<String>,
    usage: Option<String>,
    /// The chat this run opened, or found under a new id, for its Slack thread.
    opened: Option<String>,
}

fn selected(
    account: &RegisteredAccount,
    model: &str,
    role: Option<&AccountModelRef>,
) -> (BackendId, AccountModelRef) {
    let model = crate::agent::concrete_model(model);
    let row = account.cached_models.iter().find_map(|row| {
        let id = crate::agent::concrete_model(&row.id)?;
        model
            .is_none_or(|id| row.answers_to(id))
            .then_some((id, row))
    });
    let model_id = model
        .or_else(|| row.map(|(id, _)| id))
        .unwrap_or_default()
        .to_owned();
    // A role's provider belongs to its own model. A fallback row can use a different one.
    let sub_provider = model
        .and(role)
        .and_then(|r| r.sub_provider.clone())
        .or_else(|| row.and_then(|(_, row)| row.sub_provider.clone()));
    (
        account.backend,
        AccountModelRef {
            account_id: account.id.clone(),
            model_id,
            sub_provider,
            effort: role.and_then(|r| r.effort.clone()),
            speed: role.map(|r| r.speed).unwrap_or_default(),
        },
    )
}

// Resolve each firing against the current registry. Only an explicit qualifier
// narrows the account set. A custom model or stock @role can be absent from the cache.
fn select(
    mut accounts: Vec<RegisteredAccount>,
    config: OrchestrationConfig,
    selector: &str,
) -> R<(BackendId, AccountModelRef)> {
    accounts.retain(|account| account.enabled);
    accounts.sort_by_key(|account| account.status != AccountStatus::Ready);
    let Some(first) = accounts.first() else {
        return Err(Fault::new(
            "no_account",
            "Add or enable an account in Settings › Accounts to run this schedule.",
        ));
    };
    let coord = config.default_coordinator.as_ref();
    let role = coord
        .into_iter()
        .chain(config.fallback.default_chain.iter())
        .find_map(|role| {
            accounts
                .iter()
                .find(|account| {
                    account.id == role.account_id && account.status == AccountStatus::Ready
                })
                .map(|account| (account, role))
        });
    let (account, role) = match role {
        Some((account, role)) => (account, Some(role)),
        None => (first, coord.filter(|r| r.account_id == first.id)),
    };
    let fallback = selected(account, role.map_or("", |r| &r.model_id), role);
    if selector.is_empty() {
        return Ok(fallback);
    }
    accounts.sort_by_key(|account| account.id != fallback.1.account_id);
    let model = if let Some((kind, target)) = selector
        .split_once(':')
        .filter(|(k, _)| matches!(*k, "account" | "backend"))
    {
        let (key, model) = target
            .split_once(':')
            .filter(|(key, _)| !key.is_empty())
            .ok_or_else(|| {
                Fault::new(
                    "invalid_selector",
                    "Use account:<id>:<model> or backend:<name>:<model> in Settings › Schedules.",
                )
            })?;
        accounts.retain(|account| {
            if kind == "account" {
                account.id == key
            } else {
                account.backend.canonical_name() == key
            }
        });
        model
    } else {
        selector
    };
    let Some(first) = accounts.first() else {
        return Err(Fault::new(
            "no_account",
            "The selected schedule account or backend is unavailable. Update it in Settings › Schedules.",
        ));
    };
    let Some(model) = crate::agent::concrete_model(model) else {
        return Ok(if first.id == fallback.1.account_id {
            fallback
        } else {
            selected(first, "", None)
        });
    };
    for account in &accounts {
        for row in &account.cached_models {
            if crate::agent::concrete_model(&row.id).is_none() {
                continue;
            }
            let matched = if row.answers_to(model) {
                model
            } else if let Some((provider, bare)) = model.split_once('/')
                && (row.provider == provider || row.sub_provider.as_deref() == Some(provider))
                && crate::agent::concrete_model(bare).is_some()
                && row.answers_to(bare)
            {
                bare
            } else {
                continue;
            };
            let (backend, mut result) = selected(account, matched, None);
            result.sub_provider = row.sub_provider.clone();
            return Ok((backend, result));
        }
    }
    Ok(selected(first, model, None))
}

impl Services {
    async fn prepare_run(&self, run: &str, data: &Value) -> R<Launch> {
        if self.scope.cancelled() {
            return Err(Fault::cancelled());
        }
        let schedule = &data["schedule"];
        if data["wake"] == true {
            // Resolve the controller on every firing. Its port belongs to one
            // generation and only a matching port may end this turn.
            let control = self.control().ok_or_else(|| {
                Fault::new("wake_unavailable", "Waking a session is not available here")
            })?;
            let saved = schedule["wakeSession"].as_str();
            // A Slack thread wakes a chat of its own, opened for its first ask. The engine keeps it for that thread.
            let thread = schedule["thread"].is_string();
            let chat = if thread {
                let folder = schedule["cwd"].as_str().unwrap_or_default();
                let chat = control.thread_chat(folder, saved).await;
                Some(chat.map_err(|error| Fault::new("wake_session", error.message()))?)
            } else {
                None
            };
            let opened = chat.clone().filter(|chat| Some(chat.as_str()) != saved);
            let session = chat.as_deref().or(saved).ok_or_else(|| {
                Fault::new("wake_session", "This schedule has no saved session to wake")
            })?;
            // A room's saved thread may have moved or disappeared. The agent
            // runtime resolves the current thread on that bot's host before waking it.
            let group_wake = schedule["routine"]["groupOrigin"].is_object()
                && schedule["routine"]["followUp"].is_null();
            if !thread
                && !group_wake
                && !crate::schedules::rules::native_session_id(session)
                && !tokio::fs::metadata(session)
                    .await
                    .is_ok_and(|m| m.is_file())
            {
                return Err(Fault::new(
                    "wake_session",
                    format!("The session to wake is gone ({session})"),
                ));
            }
            let session = if group_wake {
                session.to_owned()
            } else {
                crate::sessions::wake_session(&self.profile, session).await?
            };
            let name = schedule["name"].as_str().unwrap_or_default();
            let title = name.strip_prefix("[agent] ").unwrap_or(name).trim();
            let params = json!({"port":control.host.port().id(),"runId":run,"sessionPath":session,
                "fromTitle":if title.is_empty() {"Scheduled wake"}else{title},
                "text":schedule["prompt"],"stoppedCode":130,"scheduleId":schedule["id"],"routine":schedule["routine"]});
            return Ok(Launch {
                wake: Some(control),
                method: "agentRuntime.wake",
                params,
                worktree: None,
                usage: None,
                opened,
            });
        }
        let files = &data["files"];
        let registry = crate::accounts::shared_registry();
        let (backend, selection) = select(
            registry.list().map_err(Fault::internal)?.accounts,
            registry
                .orchestration_get()
                .map_err(Fault::internal)?
                .config,
            schedule["model"].as_str().unwrap_or_default(),
        )?;
        let omp = if backend == BackendId::Omp {
            Some(crate::tools::ipc::system_omp().await?)
        } else {
            None
        };
        let base = schedule["cwd"]
            .as_str()
            .ok_or_else(|| Fault::new("invalid_cwd", "The schedule needs a working folder"))?;
        let worktree = if schedule["worktree"] == true {
            Some(self.schedule_worktree(run, base, schedule).await?)
        } else {
            None
        };
        let cwd = worktree.as_deref().unwrap_or(base);
        let effort = schedule["thinking"]
            .as_str()
            .or(selection.effort.as_deref());
        let approve = schedule["autoApprove"] == true;
        let mut params = json!({"run":run,"accountId":selection.account_id,"cwd":cwd,"log":files["log"],"prompt":files["prompt"]});
        let Some(omp) = omp else {
            params["backend"] = json!(backend);
            if !selection.model_id.is_empty() {
                params["model"] = json!(selection.model_id);
            }
            params["subProvider"] = json!(selection.sub_provider);
            params["effort"] = json!(effort);
            params["speed"] = json!(selection.speed);
            params["autoApprove"] = json!(approve);
            return Ok(Launch {
                wake: None,
                method: "schedules.launchAgent",
                params,
                worktree,
                usage: None,
                opened: None,
            });
        };
        let mut args = vec!["-p".to_owned()];
        let (extensions, extension_env) = super::memory_launch(cwd).await;
        args.extend(extensions);
        let bridge = self.opts["bridgeDir"]
            .as_str()
            .ok_or_else(|| Fault::new("bridge", "Missing bridge directory"))?;
        args.extend([
            "-e".to_owned(),
            Path::new(bridge)
                .join("credit-spend-run.ts")
                .to_string_lossy()
                .into_owned(),
        ]);
        if let Some(model) = crate::sidecar::omp_model_selector(
            Some(&selection.model_id),
            selection.sub_provider.as_deref(),
        ) {
            args.extend(["--model".to_owned(), model]);
        }
        if let Some(effort) = effort.filter(|s| !s.is_empty()) {
            args.extend(["--thinking".to_owned(), effort.to_owned()]);
        }
        if approve {
            args.push("--yolo".to_owned());
        }
        let usage = format!("{}.usage.json", files["log"].as_str().unwrap_or_default());
        let credit = crate::prefs::get(
            &self.profile.join("prefs.json").to_string_lossy(),
            "creditSpend",
        )? == Some(json!(true));
        let mut env = crate::tools::ipc::omp_own_env().await;
        if let Some(extra) = extension_env.as_object() {
            for (key, value) in extra {
                if let Some(value) = value.as_str() {
                    env.insert(key.clone(), value.to_owned());
                }
            }
        }
        env.insert("MOMO_RUN_USAGE".to_owned(), usage.clone());
        env.insert(
            "MOMO_CREDIT_SPEND".to_owned(),
            if credit { "1" } else { "0" }.to_owned(),
        );
        env.insert("PI_NOTIFICATIONS".to_owned(), "off".to_owned());
        env.insert("PI_NO_PTY".to_owned(), "1".to_owned());
        let spec = momo_base::launch::launch(&omp.bin, &args, momo_base::run::host_platform());
        params["supervisor"] = json!(std::env::current_exe().map_err(Fault::io)?);
        params["file"] = json!(spec.file);
        params["args"] = json!(spec.args);
        params["shell"] = json!(spec.shell);
        params["omp"] = json!(omp.bin);
        params["env"] = json!(env);
        params["header"] = json!(format!("$ omp {}\n# {cwd}\n\n", args.join(" ")));
        Ok(Launch {
            wake: None,
            method: "schedules.launch",
            params,
            worktree,
            usage: Some(usage),
            opened: None,
        })
    }
}

async fn tally(end: &mut Value, file: &str) {
    let bytes = tokio::fs::read(file).await;
    let _ = tokio::fs::remove_file(file).await;
    let Some(told) = bytes
        .ok()
        .and_then(|raw| serde_json::from_slice::<Value>(&raw).ok())
    else {
        return;
    };
    let mut usage = json!({});
    for key in ["input", "output", "cacheRead", "cacheWrite", "cost"] {
        usage[key] = if told[key].is_number() {
            told[key].clone()
        } else {
            json!(0)
        };
    }
    end["usage"] = usage;
    if let Some(session) = told["sessionFile"]
        .as_str()
        .filter(|s| Path::new(s).is_absolute())
    {
        end["session"] = json!(session);
    }
}

fn worktree_slug(name: &str, now: u64) -> String {
    let slug = name
        .strip_prefix("[agent]")
        .unwrap_or(name)
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-")
        .to_ascii_lowercase();
    let slug = if slug.is_empty() {
        "run"
    } else {
        &slug[..slug.len().min(24)]
    };
    let stamp: String = crate::clock::iso(now)
        .chars()
        .filter(char::is_ascii_digit)
        .take(12)
        .collect();
    format!("routine-{slug}-{stamp}")
}

impl Services {
    async fn schedule_worktree(&self, run: &str, base: &str, schedule: &Value) -> R<String> {
        // As every other worktree Momo makes: never the person's folder from a test or a private profile.
        let home = Some(momo_base::paths::momo_home())
            .filter(|home| !home.as_os_str().is_empty())
            .ok_or_else(|| Fault::new("no_home", "Missing home folder"))?;
        let git = git().await?;
        let slug = worktree_slug(
            schedule["name"].as_str().unwrap_or_default(),
            crate::clock::wall_ms(),
        );
        let plan = self
            .call(
                "git.worktreePlan",
                json!({"git":git,"cwd":base,"checkoutSpelling":base,"baseRef":"HEAD"}),
            )
            .await?;
        let primary = plan["primary"]
            .as_str()
            .ok_or_else(|| Fault::internal("No repository primary"))?;
        let ctx = crate::ipc::IpcContext {
            caller: crate::ipc::Caller {
                key: "schedules".into(),
                window: None,
                conn_id: None,
                device_id: None,
                schedule_reservation_id: None,
                native_window: None,
            },
            user_data: Some(self.profile.clone()),
        };
        let taken: Vec<_> = crate::sessions::ipc::session_folders(ctx)
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|entry| entry.cwd)
            .collect();
        let id = format!("schedule-{run}");
        if self.scope.cancelled() {
            return Err(Fault::cancelled());
        }
        self.call("git.worktreeAdmit",json!({"id":id,"git":git,"primary":primary,"baseCwd":base,
            "root":momo_base::paths::workspaces_root(&home),"slug":slug,"branchPrefix":"momo/","startPoint":plan["startPoint"],
            "taken":taken,"seedBudgetMs":60_000,"addTimeoutMs":300_000})).await?;
        let made = {
            let _add = crate::pool::checkout::lock(primary).await;
            if self.scope.cancelled() {
                let _ = self.call("git.worktreeRelease", json!({"id":id})).await;
                return Err(Fault::cancelled());
            }
            self.call("git.worktreeAdd", json!({"id":id})).await?
        };
        let path = made["path"]
            .as_str()
            .ok_or_else(|| Fault::internal("No worktree path"))?;
        let script = if cfg!(windows) {
            ".momo/worktree-setup.cmd"
        } else {
            ".momo/worktree-setup"
        };
        let found=self.call("git.worktreeHook",json!({"git":git,"primary":primary,"worktree":path,"script":script,"log":"momo-worktree-setup.log"})).await?;
        if !found.is_null()
            && let Err(error) = momo_base::disk::setup_worktree_hook(primary, path, found).await
        {
            eprintln!("momo-core: worktree setup failed: {error}");
        }
        if let Err(error) = self
            .call(
                "disk.provenanceMark",
                json!({"file":self.profile.join("disk-care/provenance.json"),"git":git,
            "path":path,"kind":"automation-run","owner":schedule["id"]}),
            )
            .await
        {
            eprintln!("momo-core: worktree provenance failed: {}", error.message);
        }
        Ok(path.to_owned())
    }
}

impl Services {
    pub(super) fn control(&self) -> Option<AgentControl> {
        let port = crate::agentctl::service::desktop::PORT;
        let control = crate::agentctl::service::instance(port).ok()?;
        control.host.port().serves(&self.shell).then_some(control)
    }

    async fn stop_run(&self, run: &str, wake: Option<AgentControl>) {
        let Some(control) = wake else {
            let _ = self.call("schedules.launchStop", json!({"run":run})).await;
            return;
        };
        if !control.host.port().serves(&self.shell) {
            return;
        }
        let Ok(stopped) = self
            .call(
                "agentRuntime.wakeStop",
                json!({"port":control.host.port().id(),"runId":run}),
            )
            .await
        else {
            return;
        };
        let Some(holder) = stopped["holder"].as_str() else {
            return;
        };
        // A scoped wake can stop only its own turn, even if another one has
        // already started in the tab that held it.
        let command = if let Some(token) = stopped["token"].as_str() {
            json!({"type":"agent_turn_scope","action":"stop","token":token})
        } else if stopped["started"] == true {
            json!({"type":"abort","origin":{"schedule":"routine-stop"}})
        } else {
            return;
        };
        let _ = control
            .host
            .command(holder, &command, Deadline::Default)
            .await;
    }

    async fn deliver_result(&self, data: &Value) {
        let name = data["name"].as_str().unwrap_or_default();
        let text = data["text"].as_str().unwrap_or_default();
        let (session, note) = if let Some(session) = data["to"]["session"].as_str() {
            let note = if data["failed"] == true {
                format!(
                    "The scheduled run \"{name}\" failed. Check the run history before reporting to the group."
                )
            } else {
                format!("The scheduled run \"{name}\" finished. Its answer:\n\n{text}")
            };
            (session, note)
        } else if let Some(session) = data["session"].as_str() {
            (session, text.to_owned())
        } else {
            return;
        };
        if let Some(control) = self.control() {
            if let Some(group) = data["to"].get("groupOrigin") {
                let (Some(run), Ok(origin)) =
                    (data["run"].as_str(), serde_json::from_value(group.clone()))
                else {
                    eprintln!("momo-core: invalid group schedule receipt");
                    return;
                };
                if let Err(error) = control.schedule_result(&origin, run, &note).await {
                    eprintln!(
                        "momo-core: group schedule delivery failed: {}",
                        error.message()
                    );
                }
            } else {
                control.note_session(session, &note).await;
            }
        } else {
            eprintln!("momo-core: schedule note not delivered: agent control unavailable");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account(id: &str, provider: &str) -> RegisteredAccount {
        serde_json::from_value(json!({
            "id":id,"kind":"omp","backend":{"kind":"omp"},"enabled":true,
            "storage":{"kind":"omp_profile","isolated":true},"label":id,"status":{"state":"ready"},
            "cachedModels":[{"id":"model","name":"model","provider":provider,"subProvider":provider,"aliases":["alias"]}],
            "createdAtMs":0,"updatedAtMs":0
        })).unwrap()
    }

    #[test]
    fn schedule_default_role_skips_placeholder_rows_and_keeps_real_ids() {
        for alias in [
            "default",
            "Default Model",
            "기본값",
            "@DEFAULT",
            "google/@DEFAULT",
        ] {
            let api: RegisteredAccount = serde_json::from_value(json!({
                "id":"api","kind":"direct_api","backend":{"kind":"direct_api","provider":"open_router"},
                "enabled":true,"storage":{"kind":"encrypted_secret"},"label":"API","status":{"state":"ready"},
                "cachedModels":[
                    {"id":alias,"name":alias,"provider":"google","subProvider":"stale","aliases":["alias"]},
                    {"id":"gemini-4-neon","name":"4 Neon","provider":"google","subProvider":"google","aliases":["default"]}
                ],
                "createdAtMs":0,"updatedAtMs":0
            })).unwrap();
            let config = OrchestrationConfig {
                default_coordinator: Some(AccountModelRef {
                    account_id: "api".into(),
                    model_id: alias.into(),
                    sub_provider: Some("stale".into()),
                    effort: None,
                    speed: Default::default(),
                }),
                ..Default::default()
            };
            let resolve = |selector: &str| {
                select(vec![api.clone()], config.clone(), selector)
                    .unwrap()
                    .1
            };
            let fallback = resolve(alias);
            assert_eq!(fallback.model_id, "gemini-4-neon");
            assert_eq!(fallback.sub_provider.as_deref(), Some("google"));
            assert_eq!(resolve(&format!("account:api:{alias}")), fallback);
            for id in ["Default (v2) Pro", "google/default"] {
                assert_eq!(resolve(id).model_id, id);
            }
        }
    }

    #[test]
    fn model_selection_keeps_role_options_and_explicit_account_boundaries() {
        let resolve = |selector: &str| {
            let mut disabled = account("off", "one");
            disabled.enabled = false;
            let config = OrchestrationConfig {
                default_coordinator: Some(AccountModelRef {
                    account_id: "team".into(),
                    model_id: "model".into(),
                    sub_provider: Some("two".into()),
                    effort: Some("high".into()),
                    speed: Default::default(),
                }),
                ..Default::default()
            };
            select(
                vec![account("first", "one"), account("team", "two"), disabled],
                config,
                selector,
            )
            .map(|(_, selected)| selected)
        };
        assert_eq!(resolve("").unwrap().effort.as_deref(), Some("high"));
        assert_eq!(resolve("@default").unwrap(), resolve("").unwrap());
        assert_eq!(resolve("account:first:@default").unwrap().model_id, "model");
        assert_eq!(resolve("model").unwrap().account_id, "team");
        let specific = resolve("backend:omp:one/alias").unwrap();
        assert_eq!(specific.account_id, "first");
        assert_eq!(specific.model_id, "alias");
        assert_eq!(specific.sub_provider.as_deref(), Some("one"));
        assert_eq!(
            resolve("account:first:@custom").unwrap().model_id,
            "@custom"
        );
        assert_eq!(
            resolve("account:first").unwrap_err().code,
            "invalid_selector"
        );
        assert_eq!(resolve("account:off:model").unwrap_err().code, "no_account");
    }

    #[tokio::test]
    async fn an_immediate_exit_is_kept_for_the_starter_and_only_its_controller_can_finish_it() {
        let runs = Runs::default();
        let (end, mut result) = oneshot::channel();
        runs.active
            .relock()
            .insert("r".into(), Active { end, wake: None });
        runs.finish(json!({"run":"r","code":0}), Some(99));
        assert!(matches!(
            result.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
        runs.finish(json!({"run":"r","code":1}), None);
        runs.finish(json!({"run":"r","code":2}), None);
        assert_eq!(result.await.unwrap()["code"], 1);
        assert!(runs.active.relock().is_empty());
    }

    #[tokio::test]
    async fn run_tally_uses_the_stored_session_and_removes_the_file_even_if_malformed() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("run.usage.json");
        let session = dir.path().join("session.jsonl");
        std::fs::write(
            &file,
            json!({"input":4,"output":"bad","cost":0.4,"sessionFile":session}).to_string(),
        )
        .unwrap();
        let mut end = json!({});
        tally(&mut end, file.to_str().unwrap()).await;
        assert!(!file.exists());
        assert_eq!(end["session"], json!(session));
        assert_eq!(
            end["usage"],
            json!({"input":4,"output":0,"cost":0.4,"cacheRead":0,"cacheWrite":0})
        );
        std::fs::write(&file, b"oops").unwrap();
        let mut end = json!({});
        tally(&mut end, file.to_str().unwrap()).await;
        assert!(!file.exists());
        assert_eq!(end, json!({}));
    }

    #[test]
    fn generated_worktree_name_keeps_the_existing_prefix_and_minute() {
        assert_eq!(
            worktree_slug("[agent] Check #12", 0),
            "routine-check-12-197001010000"
        );
        assert_eq!(worktree_slug("[agent] 한글", 0), "routine-run-197001010000");
    }
}
