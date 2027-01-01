//! Desktop-only page commands. Both dispatch tables are closed; a page cannot name a
//! core method, replace the Git runner, or select another lane's bridge.
use super::{
    desktop_launch, model_catalog,
    state::{Ctx, R},
};
use crate::server::Fault;
use serde_json::{Value, json};
use std::time::Duration;

fn bridge_method(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "prompt_origin_set" => "prompt_origin_set",
        "typed_prompt" => "typed_prompt",
        "next_prompt_set" => "next_prompt_set",
        "next_prompt_shown" => "next_prompt_shown",
        "abort_maintenance" => "composer.abort_maintenance",
        "regenerate_session_title" => "regenerate_title",
        "abort_eval" => "composer.abort_eval",
        "set_ultrafast_mode" => "composer.set_ultrafast",
        "restore_interrupted" => "composer.restore_interrupted",
        "get_context_inspect" => "context.inspect",
        "get_context_entry" => "context.entry",
        "get_jobs" => "composer.jobs",
        "cancel_job" => "composer.cancel_job",
        "share_session" => "composer.share",
        "get_usage" => "usage",
        "set_claude_key_enabled" => "claude_key_enabled",
        "pin_provider_account" => "provider_account_pin",
        "redeem_reset_pass" => "reset_pass_redeem",
        "get_model_roles" => "model_roles",
        "set_model_role" => "model_role_set",
        "get_compaction_points" => "compaction_points",
        "compaction_limits" => "compaction_limits",
        "set_output_style" => "output_style_set",
        "set_idle_compaction_draft" => "idle_maintenance_draft",
        "set_next_prompt_draft" => "next_prompt_draft",
        "refresh_next_prompt" => "next_prompt_refresh",
        "cancel_next_prompt" => "next_prompt_cancel",
        "complete_inline" => "next_prompt_inline",
        "set_session_pinned" => "sessions.set_pinned",
        "set_entry_label" => "sessions.set_entry_label",
        "get_session_tree" => "sessions.tree",
        "switch_leaf" => "sessions.switch_leaf",
        "fork_from" => "sessions.fork_from",
        "list_foreign_sessions" => "sessions.foreign_list",
        "import_foreign_session" => "sessions.foreign_import",
        "write_local_paste" => "sessions.write_local_paste",
        "resolve_local_url" => "sessions.resolve_local_url",
        "get_command_arg_completions" => "sessions.arg_completions",
        "add_directory" => "workspace.add_directory",
        "remove_directory" => "workspace.remove_directory",
        "transcribe_audio" => "transcribe_audio",
        "stt_prepare" => "stt_prepare",
        "stt_warm" => "stt_warm",
        "stt_stream_start" => "stt_stream_start",
        "marketplace_action" => "marketplace_action",
        "get_subagent_transcript" => "get_subagent_transcript",
        "get_settings" => "settings_get",
        "set_setting" => "settings_set",
        "get_available_models" => "models_catalog",
        "get_providers" => "providers",
        "history_record" => "history_record",
        "set_force_tool" => "composer.set_force_tool",
        "clear_context" => "composer.clear_context",
        "browser_relay_start" => "browser.relay_start",
        "browser_relay_stop" => "browser.relay_stop",
        "debug" => "debug",
        "delete_plugin_setting" => "delete_plugin_setting",
        "dictation_cleanup" => "dictation_cleanup",
        "get_agent_authoring" => "get_agent_authoring",
        "get_agent_definition" => "get_agent_definition",
        "get_agent_definitions" => "get_agent_definitions",
        "get_context_files" => "get_context_files",
        "get_delegation" => "modes.get_delegation",
        "get_gui_themes" => "get_gui_themes",
        "get_hooks" => "get_hooks",
        "get_marketplaces" => "get_marketplaces",
        "get_plugin_detail" => "get_plugin_detail",
        "get_plugins" => "get_plugins",
        "get_prompt_templates" => "get_prompt_templates",
        "get_security_dashboard" => "security_dashboard",
        "get_security_scan" => "security_scan",
        "get_skill_detail" => "get_skill_detail",
        "get_skills" => "get_skills",
        "get_ssh_hosts" => "ssh_hosts",
        "get_theme_colors" => "get_theme_colors",
        "guided_goal" => "modes.guided_goal",
        "omfg" => "modes.omfg",
        "project_ask_form" => "project_ask_form",
        "read_image_blob" => "read_image_blob",
        "revive_subagent" => "revive_subagent",
        "security_cancel" => "security_cancel",
        "security_set_disposition" => "security_set_disposition",
        "security_start" => "security_start",
        "set_agents_paused" => "modes.set_agents_paused",
        "set_context_file_enabled" => "set_context_file_enabled",
        "set_delegation" => "modes.set_delegation",
        "set_hook_enabled" => "set_hook_enabled",
        "set_plugin_enabled" => "set_plugin_enabled",
        "set_plugin_features" => "set_plugin_features",
        "set_plugin_setting" => "set_plugin_setting",
        "ssh_manage" => "ssh_manage",
        "ssh_test" => "ssh_test",
        "stt_stream_audio" => "stt_stream_audio",
        "stt_stream_cancel" => "stt_stream_cancel",
        "stt_stream_stop" => "stt_stream_stop",
        "synthesize_speech" => "synthesize_speech",
        "tan" => "modes.tan",
        _ => return None,
    })
}
/// What a tab on another backend is answered from its folder, by omp's own modules in the stock helper
/// (`stock-helper/folder.ts`): it runs no omp and no bridge. omp's settings are not among them (Settings shows none
/// there). A session pin goes into omp's pins file, which is the person's, not a session's.
fn helper_method(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "get_skills" => "folder.skills",
        "get_skill_detail" => "folder.skillDetail",
        "get_hooks" => "folder.hooks",
        "get_context_files" => "folder.contextFiles",
        "get_security_dashboard" => "folder.securityDashboard",
        "get_security_scan" => "folder.securityScan",
        "set_session_pinned" => "sessions.setPinned",
        _ => return None,
    })
}
mod dictation;
pub(super) mod mcp;
pub(super) mod repository;
mod rewrite;
mod session;
mod session_extra;
use repository::method as git_method;

async fn stock(method: &'static str, params: Value) -> R<Value> {
    let reply = desktop_launch::request(
        "stock.request",
        json!({"host":"desktop","method":method,"timeoutMs":30000}),
        Some(serde_json::to_vec(&params).map_err(Fault::internal)?),
    )
    .await?;
    serde_json::from_slice(reply.bin.as_deref().unwrap_or_default()).map_err(Fault::internal)
}

async fn setup_hook(command: &Value, cwd: &str) -> R<Value> {
    let save = command["type"] == "worktree_setup_save";
    let runner = crate::git::project::default_git_runner()
        .await
        .ok_or_else(|| Fault::new("git_missing", "Git is unavailable"))?;
    let git = crate::git::run::Git::new(runner, crate::server::Scope::detached());
    let root = match crate::git::read::primary_root(&git, cwd).await {
        Ok(root) => root,
        Err(_) if !save => return Ok(Value::Null),
        Err(e) => return Err(e),
    };
    let script = if cfg!(windows) {
        ".momo/worktree-setup.cmd"
    } else {
        ".momo/worktree-setup"
    };
    let dir = std::path::Path::new(&root).join(".momo");
    let file = std::path::Path::new(&root).join(script);
    if !save {
        if tokio::fs::symlink_metadata(&file).await.is_ok() {
            return Ok(Value::Null);
        }
        let mut draft = stock("git.setupDraft", json!({"root":root})).await?;
        if draft.is_object() {
            draft["script"] = json!(script);
        }
        return Ok(draft);
    }
    let text = command["text"]
        .as_str()
        .ok_or_else(|| Fault::invalid_params("Expected setup text"))?;
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(Fault::internal)?;
    if !tokio::fs::symlink_metadata(&dir)
        .await
        .map_err(Fault::internal)?
        .is_dir()
    {
        return Err(Fault::invalid_params("Expected .momo directory"));
    }
    let mut options = tokio::fs::OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    options.mode(0o755);
    let mut output = options.open(&file).await.map_err(|e| {
        if e.kind() == std::io::ErrorKind::AlreadyExists {
            Fault::new("setup_exists", format!("{script} already exists."))
        } else {
            Fault::internal(e)
        }
    })?;
    use tokio::io::AsyncWriteExt;
    output
        .write_all(text.as_bytes())
        .await
        .map_err(Fault::internal)?;
    output.flush().await.map_err(Fault::internal)?;
    Ok(json!({"path":file}))
}

/// Mirror only an acknowledged global save. A project or bot override in the
/// effective value of a snapshot must never become the host's default for future chats.
fn saved_approval(command: &Value, receipt: &Value) -> R<Option<&'static str>> {
    if command["type"] != "set_setting" || command["path"] != "tools.approvalMode" {
        return Ok(None);
    }
    let saved = &receipt["provenance"]["globalValue"];
    if !receipt["provenance"]["layers"].is_array() || *saved != command["value"] {
        return Err(Fault::new(
            "save_failed",
            "OMP did not save the requested approval mode",
        ));
    }
    if saved.is_null() {
        return Ok(Some("yolo"));
    }
    saved
        .as_str()
        .and_then(crate::agent::ApprovalMode::normalize_setting_value)
        .map(Some)
        .ok_or_else(|| Fault::new("invalid_params", "Invalid approval mode"))
}

async fn run(ctx: &Ctx, tab: &str, item: &Value) -> R<Value> {
    let command = &item["command"];
    let kind = command["type"].as_str().unwrap_or_default();
    let disconnected = || Fault::new("sidecar_not_connected", "The session is not connected");
    if (super::routes::changes_session(kind)
        || matches!(kind, "fork_from" | "import_foreign_session"))
        && let Some(cwd) = ctx.with(|pool| {
            let entry = pool.entry(tab)?;
            entry.device.is_none().then(|| entry.cwd.clone()).flatten()
        })
    {
        let target = command["sessionPath"]
            .as_str()
            .filter(|_| kind == "switch_session");
        if let Some(reason) = super::windows::AcquireRefusal::for_bot(&cwd, target).await {
            return Err(reason.fault());
        }
    }
    // A branched transcript or returned draft can still name the parent's
    // uploads even when the child never submits those files as a new prompt.
    if matches!(kind, "branch" | "fork" | "fork_from")
        && let Some((profile, session, backend)) = ctx.with(|pool| {
            let entry = pool.entry(tab)?;
            Some((
                pool.desktop.as_ref()?.profile.clone(),
                entry.session_file.clone()?,
                entry.backend.unwrap_or(crate::agent::BackendId::Omp),
            ))
        })
    {
        crate::web::uploads::open(&profile)
            .keep_for_fork(backend.canonical_name(), session)
            .await?;
    }
    if matches!(
        kind,
        "new_session"
            | "switch_session"
            | "branch"
            | "fork"
            | "switch_leaf"
            | "fork_from"
            | "set_model"
            | "cycle_model"
    ) {
        if !ctx.with(|pool| {
            pool.entry(tab)
                .is_some_and(|e| e.device.is_none() && !e.hosted_view)
        }) {
            return Err(disconnected());
        }
        ctx.note_counter(tab, true).await?;
    }
    // Page-only model controls and the session's own commands (a shell line, a session change) bypass
    // ipc_command_target. A tab still starting is waited for, on the exact same tab/lane fence as a state read, before
    // the target is taken: a line typed the moment a tab opens runs instead of being refused.
    if (matches!(
        kind,
        "set_model"
            | "set_fast_mode"
            | "set_ultrafast_mode"
            | "set_slow_mode"
            | "set_thinking_level"
    ) || (item["win"].is_i64() && session::stock_command(kind, command).is_some()))
        && let Some(starting) = ctx.with(|pool| pool.entry_mut(tab)?.command_start())
    {
        starting
            .settle(ctx, item["win"].as_i64().ok_or_else(disconnected)?)
            .await?;
    }
    let (cwd, lane, omp, session, usage_binding, models) = ctx
        .with(|pool| {
            let entry = pool.entry(tab)?;
            if entry.device.is_some() || entry.hosted_view {
                return None;
            }
            Some((
                entry.cwd.clone(),
                entry.local_lane.clone(),
                entry
                    .backend
                    .as_ref()
                    .is_none_or(|b| b.kind() == crate::agent::BackendKind::Omp),
                entry.session_id.clone(),
                entry
                    .account_id
                    .as_ref()
                    .filter(|_| kind == "get_usage" && !entry.switching_backend)
                    .map(|id| (id.clone(), entry.switch_gen)),
                (kind == "get_available_models")
                    .then(|| model_catalog::source(entry))
                    .flatten(),
            ))
        })
        .ok_or_else(disconnected)?;
    // The panel still has to explicitly grant a page. No listener or bridge
    // is needed for a native agent, including one on a paired computer.
    if !omp {
        match kind {
            "browser_relay_start" => return Ok(json!({"native":true})),
            "browser_relay_stop" => return Ok(Value::Null),
            _ => {}
        }
    }
    // A paired page or an agent may still be looking at the previous account.
    if !omp && kind == "get_model_roles" {
        return Ok(json!({"roles":[]}));
    }
    if matches!(
        kind,
        "transcribe_cancel" | "transcribe_audio" | "stt_prepare" | "stt_warm" | "stt_stream_start"
    ) && let Some(data) = dictation::external(tab, kind, command).await?
    {
        return Ok(data);
    }
    if matches!(
        kind,
        "session_links" | "session_link_add" | "session_link_remove"
    ) {
        let mut cmd = command.clone();
        let (file, profile) = ctx
            .with(|pool| {
                Some((
                    pool.entry(tab)?.session_file.clone(),
                    pool.desktop.as_ref()?.profile.clone(),
                ))
            })
            .ok_or_else(super::no_desktop)?;
        if cmd["all"] != true && cmd.get("sessionPath").is_none() {
            cmd["sessionPath"] =
                json!(file.ok_or_else(|| Fault::new("no_session", "Session has no saved file"))?);
        }
        let context = crate::ipc::IpcContext {
            caller: crate::ipc::Caller {
                key: tab.into(),
                window: item["win"].as_i64(),
                conn_id: None,
                device_id: None,
                schedule_reservation_id: None,
                native_window: None,
            },
            user_data: Some(profile),
        };
        return crate::sessions::ipc::ipc_sessions_links(context, vec![json!({"command":cmd})])
            .await?
            .ok_or_else(super::no_desktop);
    }
    if matches!(kind, "get_session_ports" | "end_session_port") {
        let (tag, exclude) = ctx
            .with(|pool| {
                let entry = pool.entry(tab)?;
                let pid = entry.local_status.as_ref().and_then(|v| v["pid"].as_u64());
                Some((
                    entry.process_tag.clone()?,
                    pid.into_iter().collect::<Vec<_>>(),
                ))
            })
            .ok_or_else(super::no_desktop)?;
        let mut p = json!({"env":crate::procs::SESSION_TAG_ENV,"tags":[tag],"exclude":exclude,"keepArg":crate::procs::STOCK_WORKER_ARG,"timeoutMs":10000});
        let mut listeners = desktop_launch::probe("procs.ports", p.clone()).await?;
        let rows = listeners
            .as_array_mut()
            .ok_or_else(|| Fault::internal("Missing port list"))?;
        if kind == "get_session_ports" {
            for row in rows {
                if let Some(fields) = row.as_object_mut() {
                    fields.remove("tag");
                }
            }
            return Ok(listeners);
        }
        if !command["startedMs"].is_u64()
            || !rows
                .iter()
                .any(|row| row["pid"] == command["pid"] && row["startedMs"] == command["startedMs"])
        {
            return Ok(json!({"ended":false}));
        }
        p["only"] = json!([{"pid":command["pid"],"startedMs":command["startedMs"]}]);
        p["graceMs"] = json!(2000);
        let report = desktop_launch::probe("procs.end", p).await?;
        return Ok(
            json!({"ended":report["ended"].as_array().is_some_and(|rows|rows.iter().any(|r|r["pid"]==command["pid"]))}),
        );
    }
    if matches!(kind, "worktree_setup_draft" | "worktree_setup_save") {
        let root = command["baseCwd"]
            .as_str()
            .or(cwd.as_deref())
            .ok_or_else(super::no_desktop)?;
        return setup_hook(command, root).await;
    }
    if kind == "get_model_release_dates" {
        return desktop_launch::probe("models.releaseDates", json!({})).await;
    }
    if matches!(kind, "history_recent" | "history_search" | "history_record") {
        let mut params = json!({});
        for key in ["cwd", "limit", "query", "prompt"] {
            if let Some(value) = command.get(key) {
                params[key] = value.clone();
            }
        }
        if !omp {
            let method = match kind {
                "history_recent" => "agent.historyRecent",
                "history_search" => "agent.historySearch",
                _ => {
                    if let Some(id) = session {
                        params["sessionId"] = json!(id);
                    }
                    "agent.historyRecord"
                }
            };
            return desktop_launch::probe(method, params).await;
        }
        if kind != "history_record" {
            let method = if kind == "history_recent" {
                "history.recent"
            } else {
                "history.search"
            };
            return stock(method, params).await;
        }
    }
    let timeout = Duration::from_millis(item["timeoutMs"].as_u64().unwrap_or(30000));
    if matches!(kind, "rewrite_prompt" | "cancel_prompt_rewrite") {
        return rewrite::run(
            lane.as_ref().ok_or_else(disconnected)?,
            omp,
            command,
            timeout,
        )
        .await;
    }
    let events = || {
        crate::stock::desktop()
            .map(|(_, events)| events)
            .ok_or_else(super::no_desktop)
    };
    let folder = || cwd.as_deref().ok_or_else(super::no_desktop);
    let mut params = command.clone();
    if let Some(fields) = params.as_object_mut() {
        fields.remove("id");
        fields.remove("type");
    }
    if mcp::handles(kind) {
        return mcp::run(
            ctx,
            lane.as_ref().ok_or_else(disconnected)?,
            folder()?,
            kind,
            params,
            timeout,
            omp,
        )
        .await;
    }
    if !omp && let Some(method) = helper_method(kind) {
        if kind != "set_session_pinned" {
            params["cwd"] = json!(folder()?);
        }
        return match stock(method, params).await {
            // No omp, so no pins file to keep in step: the sidebar's own pin is all there is.
            Err(fault) if kind == "set_session_pinned" && fault.code == "omp_unavailable" => {
                Ok(json!({"pinned": command["pinned"] == true}))
            }
            answer => answer,
        };
    }
    if !omp && let Some(request) = session::adapter_request(kind, command) {
        let response = lane
            .as_ref()
            .ok_or_else(disconnected)?
            .turn_target()
            .await?
            .adapter_command(crate::sidecar::LocalCommand::internal(request), timeout)
            .await?;
        return session::data(response);
    }
    if let Some(result) = session::dispatch(
        ctx,
        tab,
        kind,
        command,
        lane.as_ref(),
        cwd.as_deref(),
        timeout,
    )
    .await
    {
        return result;
    }
    match kind {
        "get_context_entry" => params = json!({"id":command["entryId"]}),
        "cancel_job" => params = json!({"id":command["jobId"]}),
        "get_command_arg_completions" => params["cwd"] = json!(folder()?),
        "resolve_local_url"
            if !command["url"]
                .as_str()
                .is_some_and(|s| s.to_ascii_lowercase().starts_with("local:")) =>
        {
            return Err(Fault::invalid_params("Expected a local URL"));
        }
        "web_peek" => {
            return desktop_launch::probe("webPeek.get", json!({"url":command["url"]})).await;
        }
        _ => {}
    }
    let method = match kind {
        "get_saved_worktrees"
        | "restore_saved_worktree"
        | "get_orphan_worktrees"
        | "remove_orphan_worktree" => {
            return repository::stored(ctx, &events()?, folder()?, command).await;
        }
        "worktree_create" | "worktree_prepare" => {
            return repository::checkout(ctx, tab, folder()?, command).await;
        }
        "worktree_name_suggest" => {
            params = json!({"text":command["text"].as_str().unwrap_or_default().chars().take(4000).collect::<String>()});
            "suggest_title"
        }
        "get_omp_update"
        | "get_plugin_doctor"
        | "get_agent_worktrees"
        | "clear_agent_worktrees" => {
            let runtime = desktop_launch::resolve(false).await?;
            let bin = runtime["runtime"]["bin"]
                .as_str()
                .ok_or_else(super::no_desktop)?;
            let method = match kind {
                "get_omp_update" => "omp.checkUpdate",
                "get_plugin_doctor" => "omp.pluginDoctor",
                _ => "omp.worktrees",
            };
            return desktop_launch::probe(method,json!({"cwd":folder()?,"bin":bin,"env":crate::stock::desktop_env(),"action":if kind=="clear_agent_worktrees"{"clear"}else{"list"}})).await;
        }
        _ if git_method(kind).is_some() => {
            let data = repository::run(
                &events()?,
                git_method(kind).unwrap(),
                tab,
                folder()?,
                command,
            )
            .await?;
            match kind {
                "pr_checkout" => {
                    params = json!({"number":command["number"],"repo":data["repo"]});
                    "git.pr_checkout"
                }
                "pr_draft" | "git_commit_message" => {
                    let bridge = ctx
                        .with(|pool| pool.desktop.as_ref().map(|desktop| desktop.bridge.clone()))
                        .ok_or_else(super::no_desktop)?;
                    let runtime = desktop_launch::resolve(false).await?;
                    let bin = runtime["runtime"]["bin"]
                        .as_str()
                        .ok_or_else(super::no_desktop)?;
                    return crate::omp::cli::draft(bin, &bridge, &data).await;
                }
                _ => return Ok(data),
            }
        }
        _ => bridge_method(kind).ok_or_else(|| {
            if omp && crate::sidecar::LocalCommand::from_page(command).is_some() {
                // The lane's own command (a transcript page, a queue change), which it declined for now.
                session::command_declined()
            } else {
                Fault::new("unsupported", format!("Unsupported desktop command {kind}"))
            }
        })?,
    };
    // A non-OMP lane has no bridge: it answers these itself. `read_image_blob` reads a picture its transcript page
    // handed a paired device by reference (`imageRefs`, agent_lane/image_refs.rs).
    if !omp
        && matches!(
            kind,
            "get_settings"
                | "set_setting"
                | "get_available_models"
                | "get_providers"
                | "read_image_blob"
        )
    {
        let message = match kind {
            "get_settings" => json!({"type":kind,"paths":params["paths"]}),
            "set_setting" => json!({"type":kind,"path":params["path"],"value":params["value"]}),
            "read_image_blob" => json!({"type":kind,"ref":params["ref"]}),
            _ => json!({"type":kind}),
        };
        let response = lane
            .ok_or_else(disconnected)?
            .command(crate::sidecar::LocalCommand::internal(message), timeout)
            .await?
            .ok_or_else(session::command_declined)?;
        return session::data(response);
    }
    let data = session::bridge(
        lane.as_ref().ok_or_else(disconnected)?,
        method,
        &params,
        timeout,
    )
    .await?;
    // A session can be replaced while stock refreshes its provider reports.
    // Only the original OMP lane can publish them, never a page-supplied account id.
    if omp
        && let Some((account_id, generation)) = usage_binding
        && let Some(reports) = data["reports"].as_array().filter(|rows| !rows.is_empty())
        && let Some(owner) = ctx.with(|pool| {
            let entry = pool.entry(tab)?;
            (!entry.switching_backend
                && entry.switch_gen == generation
                && entry.account_id.as_ref() == Some(&account_id)
                && entry.local_lane.as_ref()?.same_lane(lane.as_ref()?))
            .then(|| pool.accounts_override.clone())
        })
    {
        let registry = owner.unwrap_or_else(crate::accounts::shared_registry);
        let book = crate::usage::book_for_dir(registry.user_data());
        crate::usage::ipc::ingest_reports(&registry, &book, &account_id, reports);
    }
    if let Some(source) = models
        && data["refreshPending"] != true
    {
        model_catalog::save(ctx, tab, &source, &data["models"]).await;
    }
    if let Some(mode) = saved_approval(command, &data)? {
        let file = ctx
            .with(|pool| {
                pool.desktop
                    .as_ref()
                    .map(|desktop| desktop.profile.join("prefs.json"))
            })
            .ok_or_else(super::no_desktop)?;
        crate::prefs::powers::write_momo_approval_mode(&file, mode)
            .map_err(|error| Fault::new("io", error))?;
    }
    match kind {
        "get_jobs" => Ok(json!({"rows":data})),
        "clear_context" if data.is_null() => Err(Fault::new("busy", "Session is busy")),
        "clear_context" => Ok(json!({"cleared":true,"droppedCount":data["droppedCount"]})),
        _ => Ok(data),
    }
}

pub(super) async fn page(ctx: &Ctx, tab: &str, item: &Value) -> R<Value> {
    let command = &item["command"];
    let mut response = json!({"type":"response","command":command["type"]});
    if let Some(id) = command.get("id") {
        response["id"] = id.clone();
    }
    match run(ctx, tab, item).await {
        Ok(data) => {
            response["success"] = json!(true);
            response["data"] = data;
        }
        Err(e) => {
            response["success"] = json!(false);
            response["error"] = json!(e.message);
            response["code"] = json!(e.code);
            // The page goes to the tab that has the session instead.
            if e.code == "session_owned_elsewhere"
                && let Some(path) = command["sessionPath"].as_str()
            {
                response["data"] = ctx.session_holder(tab, path);
            }
        }
    }
    Ok(response)
}

/// Whether a page command's work ends once its request goes (`on_pool_for`): a polled read of a checkout
/// (`repository::ends_with_caller`).
pub(super) fn ends_with_caller(kind: &str) -> bool {
    repository::ends_with_caller(kind)
}

pub(super) fn repository_command(kind: &str) -> bool {
    git_method(kind).is_some()
        || matches!(
            kind,
            "get_saved_worktrees"
                | "restore_saved_worktree"
                | "get_orphan_worktrees"
                | "remove_orphan_worktree"
                | "worktree_create"
                | "worktree_prepare"
                | "worktree_name_suggest"
                | "worktree_setup_save"
                | "worktree_setup_draft"
        )
}

#[test]
fn approval_mirrors_only_confirmed_global_saves_across_backends() {
    let save = json!({"type":"set_setting", "path":"tools.approvalMode","value":"yolo"});
    let receipt =
        json!({"value":"write","provenance":{"globalValue":"yolo","layers":["global","runtime"]}});
    assert_eq!(saved_approval(&save, &receipt).unwrap(), Some("yolo"));
    assert!(saved_approval(&save, &json!({"value":"yolo"})).is_err());
    assert_eq!(
        saved_approval(&json!({"type":"get_settings"}), &receipt).unwrap(),
        None
    );
    assert_eq!(
        saved_approval(
            &json!({"type":"set_setting","path":"speech.enabled","value":true}),
            &receipt
        )
        .unwrap(),
        None
    );
}

#[test]
fn the_page_names_commands_never_raw_bridge_or_git_methods() {
    assert_eq!(
        bridge_method("get_delegation"),
        Some("modes.get_delegation")
    );
    assert_eq!(
        bridge_method("abort_maintenance"),
        Some("composer.abort_maintenance")
    );
    assert_eq!(
        bridge_method("regenerate_session_title"),
        Some("regenerate_title")
    );
    assert_eq!(bridge_method("get_skills"), Some("get_skills"));
    assert_eq!(git_method("get_git_changes"), Some("git.changes"));
    assert_eq!(git_method("git.changes"), None);
    assert_eq!(bridge_method("modes.get_delegation"), None);
    assert_eq!(bridge_method("agent_control.worker"), None);
}

#[tokio::test]
async fn saving_a_setup_draft_never_replaces_or_runs_the_hook() {
    let repo = tempfile::tempdir().unwrap();
    let path = repo.path();
    assert!(
        std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(path)
            .status()
            .unwrap()
            .success()
    );
    let root = path.to_str().unwrap();
    let command = json!({"type":"worktree_setup_save","text":"echo draft > executed"});
    let saved = setup_hook(&command, root).await.unwrap();
    let second = json!({"type":"worktree_setup_save","text":"overwrite"});
    assert_eq!(
        setup_hook(&second, root).await.unwrap_err().code,
        "setup_exists"
    );
    assert_eq!(
        std::fs::read_to_string(saved["path"].as_str().unwrap()).unwrap(),
        command["text"]
    );
    assert!(!path.join("executed").exists());
    assert!(
        setup_hook(&json!({"type":"worktree_setup_draft"}), root)
            .await
            .unwrap()
            .is_null()
    );
}

#[cfg(test)]
#[test]
fn repository_page_commands_have_native_handlers() {
    let types = include_str!("../../../../../../src/shared/rpc-types.ts");
    let mut checked = 0;
    for kind in types
        .split("type: \"")
        .skip(1)
        .filter_map(|part| part.split('"').next())
    {
        if kind == "worktree_lifecycle_settings" {
            // Handled by GuiBridgeCommand on the lane.
            continue;
        }
        if ["worktree_", "pr_", "get_git_", "git_"]
            .iter()
            .any(|prefix| kind.starts_with(prefix))
        {
            assert!(repository_command(kind), "missing page command {kind}");
            if let Some(method) = git_method(kind) {
                assert!(desktop_launch::registered(method), "{kind} needs {method}");
            }
            checked += 1;
        }
    }
    assert!(checked >= 50);
}

#[tokio::test]
async fn model_roles_use_only_a_supported_bridge_and_review_stays_available() {
    let (_profile, ctx) = super::desktop_resume::test_desktop();
    let name = "model-roles-bridge";
    let (task, mut calls) = crate::sidecar::register_test_bridge_lane(name);
    ctx.name_lane("held", Some(name.into()));
    crate::sidecar::unregister_test_lane(name);
    let command = json!({"type":"get_model_roles","compact":true});
    ctx.with(|pool| {
        pool.entry_mut("held").unwrap().backend = Some(crate::agent::BackendId::ProviderCli(
            crate::agent::ProviderCliKind::Codex,
        ));
    });
    let roles = page(&ctx, "held", &json!({"command":command}))
        .await
        .unwrap();
    assert_eq!(roles["data"], json!({"roles":[]}), "{roles}");
    // Its folder's rows and a session's pin come from the stock helper, never the lane's bridge (it has none).
    ctx.with(|pool| pool.entry_mut("held").unwrap().cwd = Some("/work".into()));
    for (kind, method) in [
        ("get_skills", "folder.skills"),
        ("get_skill_detail", "folder.skillDetail"),
        ("get_hooks", "folder.hooks"),
        ("get_context_files", "folder.contextFiles"),
        ("get_security_dashboard", "folder.securityDashboard"),
        ("get_security_scan", "folder.securityScan"),
        ("set_session_pinned", "sessions.setPinned"),
    ] {
        assert_eq!(helper_method(kind), Some(method));
        let asked = page(&ctx, "held", &json!({"command":{"type":kind}}))
            .await
            .unwrap();
        // No stock helper runs in this test: the refusal is its own.
        assert_eq!(asked["code"], "no_instance", "{asked}");
    }
    assert!(calls.try_recv().is_err());
    ctx.with(|pool| {
        let status = pool.tab_status(pool.entry("held").unwrap(), "/work");
        assert_eq!(status.get("agentControlReview"), Some(&Value::Bool(true)));
        pool.entry_mut("held").unwrap().backend = Some(crate::agent::BackendId::Omp);
    });
    super::desktop_control::command(&ctx, "held", command, Duration::from_secs(1))
        .await
        .unwrap();
    assert_eq!(
        calls.try_recv().unwrap(),
        ("model_roles".into(), json!({"compact":true}))
    );
    ctx.name_lane("held", None);
    task.await.unwrap();
}

/// A shell line typed while its tab starts waits for the start, as every page command did before the cutover.
#[tokio::test]
async fn a_shell_line_waits_for_the_tabs_start() {
    let (_profile, ctx) = super::desktop_resume::test_desktop();
    let name = "shell-line-start";
    let (task, _calls) = crate::sidecar::register_test_bridge_lane(name);
    ctx.name_lane("held", Some(name.into()));
    crate::sidecar::unregister_test_lane(name);
    ctx.with(|pool| {
        let entry = pool.entry_mut("held").unwrap();
        entry.status = "starting".into();
    });
    let item = json!({"win":6,"command":{"type":"bash","command":"echo hi"}});
    let line = page(&ctx, "held", &item);
    tokio::pin!(line);
    tokio::time::timeout(Duration::from_millis(50), &mut line)
        .await
        .expect_err("the tab is still starting");
    // The start failed: the line is told so, and never "not now".
    ctx.with(|pool| {
        let entry = pool.entry_mut("held").unwrap();
        entry.status = "error".into();
        entry.starting = None;
    });
    let answer = line.await.unwrap();
    assert_eq!(answer["code"], "sidecar_not_connected", "{answer}");
    ctx.name_lane("held", None);
    task.await.unwrap();
}

/// What only the lane can run is "not now" when an omp lane declined it, never "unsupported" (#996).
#[tokio::test]
async fn a_declined_lane_command_is_a_passing_refusal_on_omp_only() {
    let (_profile, ctx) = super::desktop_resume::test_desktop();
    let read = async |command: Value| page(&ctx, "held", &json!({"command":command})).await;
    let backend = |backend| ctx.with(|pool| pool.entry_mut("held").unwrap().backend = backend);
    let transcript = json!({"type":"get_transcript_page","fromEnd":true,"limit":50});
    let removed = json!({"type":"queue_remove","queueId":"q"});
    backend(Some(crate::agent::BackendId::Omp));
    for command in [&transcript, &removed] {
        let answer = read(command.clone()).await.unwrap();
        assert_eq!(answer["success"], false, "{answer}");
        assert_eq!(answer["code"], "sidecar_not_ready", "{answer}");
    }
    let unknown = read(json!({"type":"no_such_command"})).await.unwrap();
    assert_eq!(unknown["code"], "unsupported", "{unknown}");
    backend(Some(crate::agent::BackendId::ProviderCli(
        crate::agent::ProviderCliKind::Codex,
    )));
    let schema = read(json!({"type":"get_settings_schema"})).await.unwrap();
    assert_eq!(schema["code"], "unsupported", "{schema}");
}

#[tokio::test]
async fn agent_and_settings_share_the_native_mcp_store_and_sync_the_live_bridge() {
    let (profile, ctx) = super::desktop_resume::test_desktop();
    ctx.with(|pool| {
        pool.entry_mut("held").unwrap().cwd = Some(profile.path().to_string_lossy().into_owned())
    });
    let name = "mcp-app-list";
    let (task, mut calls) = crate::sidecar::register_test_bridge_lane(name);
    ctx.name_lane("held", Some(name.into()));
    crate::sidecar::unregister_test_lane(name);
    let list = json!({"type":"get_mcp_servers"});
    let settings = page(&ctx, "held", &json!({"command":list})).await.unwrap();
    assert_eq!(settings["success"], true, "{settings}");
    let app = super::desktop_control::command(&ctx, "held", list, Duration::from_secs(1))
        .await
        .unwrap();
    assert_eq!(app, settings);
    for _ in 0..2 {
        assert_eq!(
            calls.try_recv().unwrap(),
            ("get_mcp_servers".into(), json!({}))
        );
    }
    let added = super::desktop_control::command(&ctx,"held",
        json!({"type":"mcp_add","name":"docs","scope":"project","config":{"transport":"stdio","command":"test-docs"}}),
        Duration::from_secs(1)).await.unwrap();
    assert_eq!(added["success"], true, "{added}");
    assert!(profile.path().join(".momo/mcp.json").is_file());
    assert!(!profile.path().join(".omp").exists());
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(2), calls.recv())
            .await
            .unwrap()
            .unwrap(),
        ("mcp_sync".into(), json!({"names":["docs"]}))
    );
    // An updated extension: plugin state, the servers of its package, then the configuration.
    let seq = ctx.with(|pool| pool.entry("held").unwrap().seq);
    ctx.apply_extension_plan(
        "held",
        seq,
        &json!({"reload":true,"restart":false,"reconnect":["docs"],"mcp":{"names":[],"all":true}}),
    )
    .await
    .unwrap();
    for expected in [
        ("extension_update.reload", json!({})),
        ("extension_update.reconnect", json!({"names":["docs"]})),
        ("mcp_sync", json!({})),
    ] {
        let sent = tokio::time::timeout(Duration::from_secs(2), calls.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!((sent.0.as_str(), sent.1), expected);
    }
    // The receipt of an answered card goes into the session's own file.
    super::desktop_push(
        super::DESKTOP,
        json!({"k":"workAnswer","tab":"held","requestId":"r1","actor":"person"}),
    );
    crate::hub::run_here();
    let (method, receipt) = tokio::time::timeout(Duration::from_secs(2), calls.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(method, "agent_control.workAnswer");
    assert_eq!(receipt["target"], "held");
    assert_eq!(receipt["requestId"], "r1");
    assert_eq!(receipt["actor"], "person");
    assert!(receipt["at"].is_i64());
    ctx.name_lane("held", None);
    // The receipt's own hub task holds the lane until its answer is read.
    let mut task = task;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            crate::hub::run_here();
            tokio::select! {
                ended = &mut task => return ended.unwrap(),
                () = tokio::time::sleep(Duration::from_millis(1)) => {}
            }
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn native_preview_needs_no_omp_lane_and_start_alone_grants_nothing() {
    let (_profile, ctx) = super::desktop_resume::test_desktop();
    ctx.with(|pool| {
        pool.entry_mut("held").unwrap().backend = Some(crate::agent::BackendId::ProviderCli(
            crate::agent::ProviderCliKind::Codex,
        ))
    });
    let start = page(
        &ctx,
        "held",
        &json!({"command":{"type":"browser_relay_start"}}),
    )
    .await
    .unwrap();
    assert_eq!(start["data"], json!({"native":true}), "{start}");
    assert!(
        crate::remotebytes::preview_control("held", &[], json!({"action":"inspect"}))
            .await
            .is_err()
    );
    let stop = page(
        &ctx,
        "held",
        &json!({"command":{"type":"browser_relay_stop"}}),
    )
    .await
    .unwrap();
    assert_eq!(stop["success"], true, "{stop}");
}
