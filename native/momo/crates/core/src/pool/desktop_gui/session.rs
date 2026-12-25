//! Tab-scoped desktop commands. Never forward an unclassified page frame to stock.
use super::{Ctx, Duration, Fault, R, Value, desktop_launch::probe, json};
use crate::sidecar::{LocalCommand, LocalLane};
mod agent_files;

pub(super) async fn bridge(
    lane: &LocalLane,
    method: &str,
    params: &Value,
    timeout: Duration,
) -> R<Value> {
    lane.bridge(method, params, timeout)
        .await?
        .map_or(Ok(Value::Null), |v| {
            serde_json::from_str(v.get()).map_err(Fault::internal)
        })
}
pub(super) fn stock_command(kind: &str, c: &Value) -> Option<Value> {
    let fields: &[&str] = match kind {
        "steer_subagent" => &["subagentId", "message"],
        "get_turn_edits" | "get_session_mcp" => &[],
        "new_session" => &["parentSession"],
        "set_fast_mode" | "set_slow_mode" => &["enabled"],
        "set_subagent_subscription" | "set_thinking_level" => &["level"],
        "set_model" => &["modelId", "provider", "subProvider", "accountId"],
        "cycle_model" if c["direction"] != "backward" => &[],
        "compact" | "handoff" => &["customInstructions"],
        "branch" if c["entryId"].as_str().is_some_and(|id| !id.is_empty()) => &["entryId"],
        "fork" | "get_login_providers" | "live_stop" | "get_session_stats" => &[],
        "login" => &["providerId"],
        "logout" if c["all"] != true => &["providerId", "credentialId"],
        "bash" if c["excluded"] != true => &["command"],
        "switch_session" => &["sessionPath", "modelId", "provider"],
        "set_session_name" => &["name"],
        "btw" => &["question", "recordId"],
        "btw_cancel" => &["recordId"],
        "live_start" => &["voice", "instructions"],
        "live_mute" => &["muted"],
        "get_subagent_messages" => &["subagentId", "sessionFile", "fromByte"],
        "abort_subagent" => {
            return Some(json!({"type":"cancel_subagent","subagentId":c["agentId"]}));
        }
        _ => return None,
    };
    Some(fields_of(kind, c, fields))
}

pub(super) fn adapter_request(kind: &str, c: &Value) -> Option<Value> {
    let fields: &[&str] = match kind {
        "regenerate_session_title" | "restore_interrupted" | "retry" | "abort_maintenance" => &[],
        "get_context_inspect" => &["entries"],
        "get_context_entry" => &["entryId"],
        // Model controls have the same public fields as stock. The native adapter
        // already returns the committed effort and tier, without a composer bridge.
        "set_model" | "set_fast_mode" | "set_thinking_level" => return stock_command(kind, c),
        "set_ultrafast_mode" => &["enabled"],
        "next_prompt_set" => &["suggestions", "inline"],
        "next_prompt_shown" => &["shown"],
        "set_next_prompt_draft" => &["empty"],
        "refresh_next_prompt" => &["reason"],
        "cancel_next_prompt" => &["scope"],
        "complete_inline" => &["requestId"],
        _ => return None,
    };
    Some(fields_of(kind, c, fields))
}

fn fields_of(kind: &str, c: &Value, fields: &[&str]) -> Value {
    let mut message = json!({"type":kind});
    for key in fields {
        if let Some(v) = c.get(*key) {
            message[*key] = v.clone();
        }
    }
    message
}

pub(super) fn data(response: Value) -> R<Value> {
    if response["success"] == true {
        return Ok(response["data"].clone());
    }
    Err(Fault::new(
        response["code"]
            .as_str()
            .unwrap_or("command_failed")
            .to_owned(),
        response["error"]
            .as_str()
            .unwrap_or("Backend command failed"),
    ))
}

/// The pool and lane both exist. A declined command is a lane admission
/// failure (unavailable during a switch or unsupported on this backend).
pub(super) fn command_declined() -> Fault {
    Fault::new(
        "sidecar_not_ready",
        "The session cannot accept this command right now.",
    )
}

pub(super) struct Session<'a> {
    lane: &'a LocalLane,
    timeout: Duration,
}
impl Session<'_> {
    pub(super) async fn send(&self, command: Value) -> R<Value> {
        let response = self
            .lane
            .command(LocalCommand::internal(command), self.timeout)
            .await?
            .ok_or_else(command_declined)?;
        data(response)
    }
    pub(super) async fn ask(&self, method: &str, params: Value) -> R<Value> {
        bridge(self.lane, method, &params, self.timeout).await
    }
    pub(super) async fn state(&self) -> R<Value> {
        self.send(json!({"type":"get_state"})).await
    }

    /// The command that takes the tab to another session, under a claim on both (`routes/session_change.rs`).
    async fn change_session(&self, ctx: &Ctx, tab: &str, kind: &str, command: Value) -> R<Value> {
        // Only a named file can be held: an empty one names none.
        let target = command["sessionPath"]
            .as_str()
            .filter(|path| kind == "switch_session" && !path.is_empty())
            .map(str::to_owned);
        let claim = ctx.claim_session_change(tab, self.lane, target.as_deref())?;
        // What set off for the session it leaves arrives there first.
        if let Err(error) = ctx.mail_quiet(tab).await {
            claim.unchanged().await?;
            return Err(error);
        }
        let answer = self.send(command).await;
        match &answer {
            // Still on its way, perhaps: the claim's own reads find out (`SessionClaim::drop`).
            Err(error) if error.code == "timeout" => drop(claim),
            Err(error) if error.code == command_declined().code => claim.unchanged().await?,
            _ => claim.settle().await?,
        }
        let data = answer?;
        self.note_session_change(ctx, tab, kind, &data).await?;
        Ok(data)
    }

    /// A new session already has a file by the time the page hydrates it. Only the
    /// committed command distinguishes it from a saved session opened in the same tab.
    async fn note_session_change(&self, ctx: &Ctx, tab: &str, kind: &str, data: &Value) -> R<()> {
        let unstarted = match kind {
            "new_session" => true,
            "switch_session" | "branch" => false,
            _ => return Ok(()),
        };
        if data["cancelled"] != true
            && ctx.with(|pool| {
                pool.entry(tab)
                    .and_then(|entry| entry.local_lane.as_ref())
                    .is_some_and(|lane| lane.same_lane(self.lane))
            })
        {
            ctx.note_unstarted(tab, unstarted).await?;
        }
        Ok(())
    }

    async fn accounts(&self, c: &Value) -> R<Value> {
        let provider = &c["providerId"];
        let mut stock = self
            .send(json!({"type":"get_logout_accounts","providerId":provider}))
            .await?;
        let usage = self
            .ask(
                "provider_accounts",
                json!({"providerId":provider,"refresh":c["refresh"]==true}),
            )
            .await
            .unwrap_or_else(|e| {
                stock["usageError"] = json!(e.message);
                Value::Null
            });
        stock["providerId"] = provider.clone();
        if let Some(p) = usage.get("credentialProvider") {
            stock["credentialProvider"] = p.clone();
        }
        for row in stock["accounts"].as_array_mut().into_iter().flatten() {
            let q = usage["accounts"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|q| q["credentialId"] == row["credentialId"]);
            row["inUse"] = json!(row["credentialId"] == usage["pinnedCredentialId"]);
            row["state"] = json!("unknown");
            row["limits"] = json!([]);
            if let Some(q) = q {
                for key in [
                    "state",
                    "limits",
                    "remainingFraction",
                    "fetchedAt",
                    "identityKey",
                    "resetPasses",
                    "credits",
                ] {
                    if let Some(v) = q.get(key) {
                        row[key] = v.clone();
                    }
                }
                if q["state"] == "depleted" {
                    row["limitedUntil"] = q["resetsAt"].clone();
                }
            }
        }
        Ok(stock)
    }

    /// Stock's goal rules (`tabCommands`), over the pool's own desktop connection.
    async fn goal_rule(ctx: &Ctx, method: &'static str, params: Value) -> R<Value> {
        let events = ctx
            .with(|pool| pool.desktop.as_ref().map(|desktop| desktop.events.clone()))
            .ok_or_else(super::super::no_desktop)?;
        let reply = super::desktop_launch::request_with(events, method, params, None).await?;
        serde_json::from_str(reply.result.get()).map_err(Fault::internal)
    }

    async fn goal(&self, ctx: &Ctx, c: &Value) -> R<Value> {
        let plan = if c["type"] == "get_goal" {
            json!({"kind":"action","action":"get"})
        } else {
            Self::goal_rule(ctx, "tabCommands.goalPlan", json!({"command":c})).await?
        };
        let mut result = match plan["kind"].as_str() {
            Some("action") => {
                if plan["action"] == "resume" {
                    let _ = self.ask("modes.goal_resume_time_limit", json!({})).await;
                }
                self.send(json!({"type":"goal","op":plan["action"]}))
                    .await?
            }
            Some("limits") if plan.get("tokenBudget").is_some() => {
                self.ask(
                    "modes.goal_set_budget",
                    json!({"tokenBudget":plan["tokenBudget"]}),
                )
                .await?
            }
            _ => self.send(json!({"type":"goal","op":"get"})).await?,
        };
        let objective = plan["kind"] == "objective";
        let mut fresh = false;
        if objective {
            let current =
                Self::goal_rule(ctx, "tabCommands.goalState", json!({"result":result})).await?;
            let mut next = json!({"objective":plan["objective"]});
            if current["state"]["enabled"] == true {
                if let Some(v) = plan.get("tokenBudget") {
                    next["tokenBudget"] = v.clone();
                }
                result = self.ask("modes.goal_replace", next).await?;
            } else {
                if current["state"]["status"] == "paused" {
                    return Err(Fault::new("busy", "Resume or drop the paused goal first"));
                }
                fresh = true;
                next["type"] = json!("goal");
                next["op"] = json!("create");
                if let Some(v) = plan.get("tokenBudget") {
                    next["token_budget"] = v.clone();
                }
                result = self.send(next).await?;
            }
        }
        if let Some(minutes) = plan.get("timeLimitMinutes")
            && !(fresh && minutes.is_null())
        {
            self.ask("modes.goal_set_time_limit", json!({"minutes":minutes}))
                .await?;
        }
        let mut view =
            Self::goal_rule(ctx, "tabCommands.goalState", json!({"result":result})).await?;
        if objective {
            if self.state().await?["isStreaming"] != true {
                self.send(json!({"type":"prompt","message":plan["message"],"streamingBehavior":"followUp"})).await?;
            } else if plan["reportSkip"] == true {
                view["state"]["promptSkipped"] = json!(true);
            }
        }
        if view["timed"] == true
            && let Ok(time) = self.ask("modes.goal_time_limit", json!({})).await
        {
            view["state"]["timeLimitSeconds"] = time["timeLimitSeconds"].clone();
        }
        Ok(view["state"].take())
    }

    async fn tools(&self) -> R<Value> {
        let state = self.state().await?;
        let extra = self.ask("composer.tool_extras", json!({})).await?;
        let mut tools = vec![];
        for tool in state["dumpTools"].as_array().into_iter().flatten() {
            let source = extra["sources"][tool["name"].as_str().unwrap_or_default()]
                .as_str()
                .unwrap_or("extension");
            tools.push(
                json!({"name":tool["name"],"description":tool["description"],"source":source}),
            );
        }
        tools.extend(extra["mounted"].as_array().into_iter().flatten().cloned());
        Ok(json!({"tools":tools}))
    }
}

pub(super) async fn dispatch(
    ctx: &Ctx,
    tab: &str,
    kind: &str,
    c: &Value,
    lane: Option<&LocalLane>,
    cwd: Option<&str>,
    timeout: Duration,
) -> Option<R<Value>> {
    let s = Session {
        lane: lane?,
        timeout,
    };
    if kind == "eval" && c["language"].as_str().is_some_and(|v| v != "python") {
        return Some(Err(Fault::invalid_params(
            "Interactive eval requires Python",
        )));
    }
    // Shell and eval lines never emit agent_start. Keep the tab as soon as
    // the person submits one, even if they switch away before it answers.
    if matches!(kind, "bash" | "eval")
        && let Err(error) = ctx.note_unstarted(tab, false).await
    {
        return Some(Err(error));
    }
    if let Some(command) = stock_command(kind, c) {
        return Some(async{
            if kind=="set_session_name" && let Some(path)=c["sessionPath"].as_str() &&
                !ctx.with(|pool|pool.entry(tab).is_some_and(|e|e.session_file.as_deref()==Some(path))){
                let runtime=super::desktop_launch::resolve(false).await?;
                return probe("omp.renameStoredSession",json!({"bin":runtime["runtime"]["bin"],"env":crate::stock::desktop_env(),"cwd":cwd,"sessionPath":path,"name":c["name"]})).await;
            }
            let mut data=if super::super::routes::changes_session(kind) {
                s.change_session(ctx, tab, kind, command).await?
            } else {
                s.send(command).await?
            };
            if kind=="get_session_stats"&& let Ok(history)=s.ask("sessions.usage_history",json!({})).await{data["history"]=history;}
            if kind=="set_thinking_level"{
                let state=s.state().await?;
                let extras=s.ask("composer.state",json!({})).await.unwrap_or_default();
                return Ok(json!({"thinkingLevel":state["thinkingLevel"],"thinkingConfigured":extras.get("thinkingConfigured").unwrap_or(&c["level"])}));
            }
            Ok(data)
        }.await);
    }
    Some(match kind {
        "read_agent_file"
        | "write_agent_file"
        | "delete_agent_file"
        | "install_agent_templates" => self::agent_files::dispatch(&s, kind, c).await,
        "get_plugin_ui" | "plugin_ui_consent" | "read_plugin_ui_surface" => s.plugin(kind, c).await,
        "dump_session_archive" | "discard_session_archive" => s.archive(kind, c).await,
        "fresh" | "shake_context" | "retry" | "reload_plugins" | "set_prewalk" | "move_session" => {
            s.slash(kind, c, cwd).await
        }
        "security_validate" => {
            async {
                let data = s
                    .ask(
                        "security_validation_prompt",
                        json!({"scanId":c["scanId"],"findingId":c["findingId"]}),
                    )
                    .await?;
                s.send(
                json!({"type":"prompt","message":data["prompt"],"streamingBehavior":"followUp"}),
            )
            .await?;
                Ok(json!({"accepted":true}))
            }
            .await
        }
        "set_claude_api_auto_model" => {
            async {
                let (user_data, account) = ctx.with(|pool| {
                    let user_data = pool
                        .accounts_override
                        .as_ref()
                        .map(|r| r.user_data().to_owned());
                    let account = pool.entry(tab).and_then(|entry| entry.account_id.clone());
                    (user_data, account)
                });
                let account =
                    account.ok_or_else(|| Fault::new("invalid_account", "Missing OMP account"))?;
                let providers =
                    crate::models::ipc::claude_key_providers(user_data, account).await?;
                let offers = s
                    .ask(
                        "claude_api.offers",
                        json!({"modelId":c["modelId"],"providers":providers}),
                    )
                    .await?;
                let provider = probe(
                    "models.claudeRoutePick",
                    json!({"eligible":offers["eligible"],"pinned":offers["pinned"]}),
                )
                .await?;
                s.ask(
                    "claude_api.select",
                    json!({"ticket":offers["ticket"],"provider":provider}),
                )
                .await
            }
            .await
        }
        "login_cancel" => {
            async {
                let url = url::Url::parse(c["url"].as_str().unwrap_or_default())
                    .map_err(Fault::invalid_params)?;
                let get = |key: &str| {
                    url.query_pairs()
                        .find(|(k, _)| k == key)
                        .map(|(_, v)| v.into_owned())
                };
                let mut redirect = get("redirect_uri")
                    .and_then(|v| url::Url::parse(&v).ok())
                    .ok_or_else(|| Fault::new("no_loopback_callback", "Missing redirect URI"))?;
                redirect.set_query(None);
                redirect.set_fragment(None);
                probe(
                    "remotebytes.signInCancel",
                    json!({"url":redirect.as_str(),"state":get("state")}),
                )
                .await
            }
            .await
        }
        "get_goal" | "set_goal" => s.goal(ctx, c).await,
        "get_active_tools" => s.tools().await,
        "get_provider_accounts" => s.accounts(c).await,
        "logout" => {
            s.ask("provider_logout", json!({"providerId":c["providerId"]}))
                .await
        }
        "cycle_model" => s.ask("composer.cycle_model_backward", json!({})).await,
        "bash" => {
            s.ask("composer.bash_excluded", json!({"command":c["command"]}))
                .await
        }
        "eval" => {
            async {
                let mut result = s
                    .ask(
                        "composer.eval",
                        json!({"code":c["code"],"excluded":c["excluded"]==true}),
                    )
                    .await?;
                result["language"] = json!("python");
                result["code"] = c["code"].clone();
                result["excluded"] = json!(c["excluded"] == true);
                Ok(result)
            }
            .await
        }
        _ => return None,
    })
}

#[tokio::test]
async fn session_changes_and_typed_lines_update_unstarted_on_the_current_lane() {
    let ctx = Ctx {
        out: crate::hub::Out::of(7),
        pool: Default::default(),
        channels: Default::default(),
        frames: Default::default(),
    };
    let name = "desktop-session-change";
    let (task, mut requests) = crate::sidecar::register_test_bridge_lane(name);
    let lane = crate::sidecar::local_lane(name).unwrap();
    crate::sidecar::unregister_test_lane(name);
    let mut entry =
        crate::pool::state::Entry::new(1, "tab".into(), 1, "agent".into(), "ready".into());
    entry.cwd = Some("/work".into());
    entry.local_lane = Some(lane.clone());
    ctx.with(|pool| pool.entries.push(entry));
    let session = Session {
        lane: &lane,
        timeout: Duration::from_secs(1),
    };
    for (kind, cancelled, expected) in [
        ("new_session", true, false),
        ("new_session", false, true),
        ("get_state", false, true),
        ("switch_session", true, true),
        ("branch", true, true),
        ("branch", false, false),
        ("new_session", false, true),
        ("switch_session", false, false),
    ] {
        session
            .note_session_change(&ctx, "tab", kind, &json!({"cancelled":cancelled}))
            .await
            .unwrap();
        let status = ctx.with(|pool| pool.tab_status(&pool.entries[0], "/work"));
        assert_eq!(status.get("unstarted").is_some(), expected, "{kind}");
    }
    // These inputs go through the bridge, outside the ordinary stock bash command.
    for (kind, command, expected) in [
        ("eval", json!({"language":"ruby","code":"1"}), None),
        ("eval", json!({"code":"1"}), Some("composer.eval")),
        (
            "bash",
            json!({"excluded":true,"command":"echo hi"}),
            Some("composer.bash_excluded"),
        ),
    ] {
        ctx.with(|pool| pool.entries[0].unstarted = true);
        let result = dispatch(
            &ctx,
            "tab",
            kind,
            &command,
            Some(&lane),
            None,
            session.timeout,
        )
        .await
        .unwrap();
        if let Some(method) = expected {
            result.unwrap();
            assert_eq!(requests.try_recv().unwrap().0, method);
        } else {
            assert!(result.is_err());
            assert!(requests.try_recv().is_err());
        }
        assert_eq!(
            ctx.with(|pool| pool.entries[0].unstarted),
            expected.is_none()
        );
    }
    ctx.with(|pool| pool.entries[0].local_lane = None);
    session
        .note_session_change(&ctx, "tab", "new_session", &json!({}))
        .await
        .unwrap();
    assert!(!ctx.with(|pool| pool.entries[0].unstarted));
    drop(lane);
    task.await.unwrap();
}

#[test]
fn stock_only_receives_the_contract_fields() {
    assert_eq!(
        stock_command(
            "branch",
            &json!({"entryId":"row","type":"prompt","itemTab":"other"})
        ),
        Some(json!({"type":"branch","entryId":"row"}))
    );
    assert!(stock_command("branch", &json!({})).is_none());
    assert!(stock_command("branch", &json!({"entryId":""})).is_none());
    assert_eq!(
        stock_command(
            "set_model",
            &json!({"type":"prompt","modelId":"model","provider":"provider","args":["--unsafe"]})
        ),
        Some(json!({"type":"set_model","modelId":"model","provider":"provider"}))
    );
    assert_eq!(
        adapter_request(
            "get_context_entry",
            &json!({"entryId":"row","type":"prompt","itemTab":"worker"})
        ),
        Some(json!({"type":"get_context_entry","entryId":"row"}))
    );
    for (kind, key, value) in [
        ("set_fast_mode", "enabled", json!(true)),
        ("set_ultrafast_mode", "enabled", json!(false)),
        ("set_thinking_level", "level", json!("high")),
        ("set_model", "modelId", json!("model")),
    ] {
        let page = json!({"type":kind,(key):value,"id":"page","itemTab":"other","args":["extra"]});
        assert_eq!(
            adapter_request(kind, &page),
            Some(json!({"type":kind,(key):value}))
        );
    }
    assert!(adapter_request("agent_control_worker", &json!({})).is_none());
    assert!(stock_command("prompt", &json!({})).is_none());
    assert!(stock_command("agent_control_worker", &json!({})).is_none());
}
