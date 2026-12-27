//! Paired computers always request the *local* owner's catalog. A forwarding
//! target, storage location or window in the payload is never a trusted input.
use super::*;
use crate::remote::devices::notices::SESSIONS_DELETED_MAX_PATHS;
use crate::schedules::rules::native_session_id;
use crate::sessions::deleted;

pub const PAGE_BYTES: usize = 1 << 20;

pub fn bind(device: &str, events: Events) {
    if let Some(index) = INDEX.relock().as_mut() {
        index.device = Some(device.to_owned());
        // Mutations originate in the IPC service. Deliver them to the same
        // desktop pump as the file watcher rather than to the shell.
        index.events = Some(events);
    }
}

fn invalid() -> Fault {
    Fault::new("invalid_params", "Invalid paired session request")
}

fn hidden(ctx: &IpcContext) -> Result<Vec<String>, Fault> {
    let prefs = ctx
        .user_data
        .as_ref()
        .ok_or_else(invalid)?
        .join("prefs.json");
    hidden_paths(&prefs.to_string_lossy())
}

pub fn hidden_paths(file: &str) -> Result<Vec<String>, Fault> {
    let hidden = crate::prefs::get(file, "sidebar.agentHidden")?;
    Ok(hidden
        .as_ref()
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|row| row.as_str().map(str::to_owned))
        .collect())
}

fn folder(index: &Binding, params: &Value) -> Result<Option<String>, Fault> {
    if params
        .get("cwd")
        .is_some_and(|dir| !dir.as_str().is_some_and(|s| valid_path(s) && absolute(s)))
        || params.get("forAgents").is_some_and(|flag| flag != true)
    {
        return Err(invalid());
    }
    match params["scope"].as_str() {
        Some("global") => Ok(None),
        Some("local") => params["cwd"]
            .as_str()
            .or(index.default_cwd.as_deref())
            .map(|s| Some(index.resolve(s)))
            .ok_or_else(invalid),
        _ => Err(invalid()),
    }
}

fn page(edition: &Edition, request: &Value) -> Result<Value, Fault> {
    let mut offset = request["offset"]
        .as_u64()
        .filter(|n| *n <= 9_007_199_254_740_991)
        .ok_or_else(invalid)? as usize;
    if request
        .get("version")
        .is_some_and(|version| !version.is_string())
    {
        return Err(invalid());
    }
    if request["version"] != edition.version {
        offset = 0;
    }
    let mut scratch = Vec::new();
    let mut batch = Vec::new();
    let mut bytes = 0;
    for (i, row) in edition.sessions.iter().enumerate().skip(offset) {
        let size = edition.row_bytes(i, &mut scratch)?;
        if size > PAGE_BYTES {
            return Err(Fault::new(
                "remote_blocked",
                "Session metadata exceeds the page size.",
            ));
        }
        if size + bytes > PAGE_BYTES {
            break;
        }
        bytes += size;
        batch.push(row.clone());
    }
    let next = offset + batch.len();
    let mut list = edition.metadata();
    list["sessions"] = Value::Array(batch);
    list["offset"] = json!(offset);
    if next < edition.sessions.len() {
        list["next"] = json!(next);
    }
    Ok(list)
}

async fn list(ctx: IpcContext, params: &Value) -> Result<Value, Fault> {
    let index = binding();
    let cwd = folder(&index, params)?;
    if params.get("versioned").is_some_and(|v| v != true) {
        return Err(invalid());
    }
    let for_agents = params["forAgents"] == true;
    if !for_agents && cwd.is_none() && params["versioned"] == true {
        let edition = listing::list(ctx, None).await?;
        return match params.get("page") {
            Some(request) => page(&edition, request),
            None => Ok(edition.into_value()),
        };
    }
    let mut list = if for_agents {
        // No live-only aliases or hidden journal contents in a listing for
        // agents. The stock index and the local journal reader own this data.
        let hidden = hidden(&ctx)?;
        let stock = listing::stock_rows(&ctx, &index).await;
        let ready = stock.is_ok();
        // Stock may be offline while a CLI is writing native journals.
        let mut stock = stock.unwrap_or_else(|_| json!({"sessions":[]}));
        let rows = stock["sessions"].as_array_mut().ok_or_else(invalid)?;
        let facts = listing::pool_facts(ctx.clone()).await?;
        listing::families(index.control_port, rows);
        for row in &mut *rows {
            if hidden.iter().any(|path| row["path"] == *path) {
                row["agentHidden"] = json!(true);
                row["title"] = Value::Null;
                row["firstMessage"] = json!("");
                if let Some(fields) = row.as_object_mut() {
                    fields.remove("autoTitle");
                }
            }
        }
        if index.bots.is_some() {
            let held = listing::agent_held_paths(&facts);
            let query = serde_json::from_value(
                json!({"profile":ctx.user_data,"bots":index.bots,"hidden":hidden,"held":held}),
            )
            .map_err(Fault::internal)?;
            let native =
                crate::sessions::blocking(move || crate::sessions::catalog::agent_rows(query))
                    .await?;
            rows.extend(native);
            listing::sort(rows);
        }
        listing::decorate(rows, &facts);
        json!({"forAgents":true,"ready":ready,"sessions":rows})
    } else {
        listing::list(ctx, None).await?.into_value()
    };
    let rows = list["sessions"].as_array_mut().ok_or_else(invalid)?;
    if let Some(cwd) = &cwd {
        rows.retain(|row| {
            row["cwd"]
                .as_str()
                .is_some_and(|s| index.resolve(s) == *cwd)
        });
    }
    deleted::retain_visible(rows, |row| row["path"].as_str());
    if for_agents {
        Ok(list)
    } else {
        Ok(list["sessions"].take())
    }
}

/// A control-tool request must run on the owner with that profile's hidden
/// ids, even when the desktop already has a sidebar copy of the host's rows.
pub async fn agent_sessions(
    ctx: IpcContext,
    device: Option<&str>,
    query: Option<&str>,
) -> Result<Value, Fault> {
    let mut params = json!({"scope":"global","forAgents":true});
    let method = if let Some(query) = query {
        params["query"] = json!(query);
        "sessions.search"
    } else {
        "sessions.list"
    };
    let mut answer = match device {
        Some(device) => {
            crate::remote::devices::host_call::request(device, method, params, None).await?
        }
        None => request(ctx, method, params).await?,
    };
    if query.is_some() {
        return Ok(answer);
    }
    if answer["forAgents"] != true
        || (answer["ready"] != true && answer["sessions"].as_array().is_none_or(Vec::is_empty))
    {
        return Err(Fault::new(
            "sessions_unavailable",
            "Saved sessions are unavailable",
        ));
    }
    Ok(answer["sessions"].take())
}

pub async fn request(ctx: IpcContext, method: &str, mut params: Value) -> Result<Value, Fault> {
    if !params.is_object() || params.get("device").is_some() {
        return Err(invalid());
    }
    let path = params["sessionPath"].as_str().unwrap_or_default();
    match method {
        "sessions.handoff.folder"
        | "sessions.handoff.put"
        | "sessions.handoff.commit"
        | "sessions.handoff.abort" => return lifecycle::receive(ctx, method, &params).await,
        "sessions.list" => return list(ctx, &params).await,
        "sessions.search" => {
            let index = binding();
            let cwd = folder(&index, &params)?;
            let hidden = if params["forAgents"] == true {
                hidden(&ctx)?
            } else {
                vec![]
            };
            return search_local(
                ctx,
                params["query"].as_str().ok_or_else(invalid)?,
                index,
                cwd,
                &hidden,
            )
            .await;
        }
        "sessions.deleted" => {
            let paths = params["paths"]
                .as_array()
                .filter(|rows| rows.len() <= SESSIONS_DELETED_MAX_PATHS)
                .ok_or_else(invalid)?;
            let mut gone = Vec::new();
            for value in paths {
                let path = value
                    .as_str()
                    .filter(|s| !s.is_empty() && valid_path(s))
                    .ok_or_else(invalid)?;
                if deleted::has(path, None) {
                    gone.push(path);
                }
            }
            return Ok(json!({"paths":gone}));
        }
        _ => {}
    }
    let native = native_session_id(path);
    let result = match method {
        "sessions.links" => ipc_sessions_links(ctx, vec![params]),
        "sessions.targets" => ipc_sessions_targets(ctx, vec![params]),
        "sessions.artwork" => ipc_sessions_artwork(ctx, vec![params]),
        "sessions.pullRequest" => ipc_sessions_pull_request(ctx, vec![params]),
        _ if !valid_path(path) || !(native || (absolute(path) && stock_file(path))) => {
            return Err(invalid());
        }
        "sessions.kindFor" | "sessions.folder" => {
            if params.get("restore").is_some_and(|v| !v.is_boolean()) {
                return Err(invalid());
            }
            // A device asks for the folder right before it opens the session. Its tab.open is a round trip away, or
            // never comes when the folder is missing.
            if method == "sessions.folder" && !native {
                deleted::ask(path, None);
            }
            let mut info = if native {
                if method == "sessions.folder" {
                    return Ok(json!({"folder":null,"missing":false,"saved":null}));
                }
                catalog_row(ctx.clone(), path).await?
            } else {
                stored_folder(&ctx, path).await?
            };
            return Ok(if method == "sessions.kindFor" {
                json!(info["kind"].as_str().unwrap_or("agent"))
            } else {
                restore_folder(&ctx, path, &mut info, params["restore"] == true).await?;
                json!({"folder":info["folder"],"missing":info["missing"],"saved":info["saved"]})
            });
        }
        "sessions.messages" | "sessions.tail" => {
            let read = if method == "sessions.tail" {
                Read::Tail(params["botId"].as_str())
            } else {
                Read::Whole
            };
            return messages(ctx.clone(), path, hidden(&ctx)?, read).await;
        }
        "sessions.pace" => {
            refuse_hidden(&hidden(&ctx)?, path, path)?;
            return Ok(session_pace(path).await.unwrap_or_default());
        }
        "sessions.delete" if params["botCleanup"] == true => {
            delete_bot_session(ctx, params).await?;
            return Ok(Value::Null);
        }
        "sessions.delete" | "sessions.deleteIfClosed" => {
            params["onlyIfClosed"] = json!(method == "sessions.deleteIfClosed");
            ipc_sessions_delete(ctx, vec![params])
        }
        "sessions.rename" => ipc_sessions_rename(ctx, vec![params]),
        "sessions.move" => {
            let from = path.to_owned();
            let moved = ipc_sessions_move(ctx.clone(), vec![params]).await?;
            // The computer that asked moves its own pins; the ones here are this computer's.
            if let Some(to) = moved.as_ref().and_then(Value::as_str)
                && let Err(fault) =
                    crate::prefs::ipc::sidebar_session_moved(&ctx, from, to.to_owned()).await
            {
                eprintln!("momo-core: a moved session's pin stayed: {}", fault.code);
            }
            return Ok(moved.unwrap_or_default());
        }
        "sessions.stop" => ipc_sessions_stop(ctx, vec![params]),
        _ => return Err(Fault::new("unsupported", "Unknown session method")),
    }
    .await?;
    Ok(result.unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn catalog_pages_resume_only_the_edition_that_sent_the_offset() {
        let list = Edition::new(
            "first.2".into(),
            vec![
                json!({"path":"one","title":"x".repeat(PAGE_BYTES/2)}),
                json!({"path":"two","title":"x".repeat(PAGE_BYTES/2)}),
            ],
            Some(json!({"live":true,"stock":true,"native":true})),
        );
        let restart = page(&list, &json!({"offset":1,"version":"first.1"})).unwrap();
        assert_eq!(restart["offset"], 0);
        assert_eq!(restart["next"], 1);
        assert_eq!(restart["sessions"][0]["path"], "one");
        let last = page(&list, &json!({"offset":1,"version":"first.2"})).unwrap();
        assert_eq!(last["sessions"][0]["path"], "two");
        assert!(last.get("next").is_none());
        assert_eq!(last["sources"], restart["sources"]);
        assert!(
            page(
                &Edition::new("big.1".into(), vec![json!("x".repeat(PAGE_BYTES))], None),
                &json!({"offset":0})
            )
            .is_err()
        );
    }

    #[test]
    fn exact_page_limit_and_retry_offsets_use_encoded_bytes_of_this_version() {
        // The surrounding JSON quotes count too. A request beyond the last row still returns
        // the requested offset on this version, and restarts from zero on any other version.
        let first = json!("a".repeat(PAGE_BYTES - 2));
        let edition = Edition::new("h.1".into(), vec![first, json!("b")], None);
        let head = page(&edition, &json!({"offset":0})).unwrap();
        assert_eq!(head["next"], 1);
        assert_eq!(head["sessions"].as_array().unwrap().len(), 1);
        let beyond = page(&edition, &json!({"offset":3,"version":"h.1"})).unwrap();
        assert_eq!(beyond["offset"], 3);
        assert_eq!(beyond["sessions"], json!([]));
        assert!(beyond.get("next").is_none());
        let new = Edition::new("h.2".into(), vec![json!("c"), json!("d")], None);
        let restart = page(&new, &json!({"offset":1,"version":"h.1"})).unwrap();
        assert_eq!(restart["offset"], 0);
        assert_eq!(restart["sessions"], json!(["c", "d"]));
        assert!(restart.get("next").is_none());
        for bad in [
            json!({}),
            json!({"offset":-1}),
            json!({"offset":0,"version":9}),
            json!({"offset":9_007_199_254_740_992_u64}),
        ] {
            assert_eq!(page(&edition, &bad).unwrap_err().code, "invalid_params");
        }
    }

    #[tokio::test]
    async fn paired_handoff_uses_the_host_profile_and_authenticated_sender() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = |device: &str| IpcContext {
            caller: serde_json::from_value(json!({"key":"peer","deviceId":device})).unwrap(),
            user_data: Some(dir.path().to_owned()),
        };
        let folder = request(
            ctx("one"),
            "sessions.handoff.folder",
            json!({"cwd":dir.path(),"origin":null}),
        )
        .await
        .unwrap();
        assert_eq!(folder["folder"], json!(dir.path()));
        let part = json!({"id":"transfer-123","rel":"session.jsonl","dataBase64":"e30K","offset":0,
            "userData":"wrong","from":"spoof"});
        let received = request(ctx("one"), "sessions.handoff.put", part.clone())
            .await
            .unwrap();
        assert_eq!(received["received"], 3);
        assert_eq!(
            std::fs::read(dir.path().join("handoff-in/transfer-123/session.jsonl")).unwrap(),
            b"{}\n"
        );
        assert_eq!(
            request(ctx("two"), "sessions.handoff.abort", part.clone())
                .await
                .unwrap_err()
                .code,
            "handoff_unknown"
        );
        let aborted = request(ctx("one"), "sessions.handoff.abort", part.clone())
            .await
            .unwrap();
        assert_eq!(aborted["state"], "aborted");
        assert_eq!(
            request(ctx("one"), "sessions.handoff.put", part)
                .await
                .unwrap_err()
                .code,
            "handoff_aborted"
        );
        assert_eq!(
            request(
                ctx("one"),
                "sessions.handoff.commit",
                json!({"id":"transfer-123","cwd":"relative","fileName":"a.jsonl"})
            )
            .await
            .unwrap_err()
            .code,
            "invalid_params"
        );
    }

    #[tokio::test]
    async fn paired_session_requests_do_not_forward_mutations_or_follow_relative_files() {
        for (method, payload) in [
            (
                "sessions.delete",
                json!({"device":"third","sessionPath":"example.jsonl"}),
            ),
            ("sessions.messages", json!({"sessionPath":"../other.jsonl"})),
            (
                "sessions.deleted",
                json!({"paths":vec!["x";SESSIONS_DELETED_MAX_PATHS+1]}),
            ),
            ("sessions.list", json!({"scope":"local","cwd":"relative"})),
            ("sessions.list", json!({"scope":"invalid"})),
        ] {
            let ctx = IpcContext {
                caller: serde_json::from_value(json!({"key":"peer"})).unwrap(),
                user_data: None,
            };
            let error = request(ctx, method, payload).await.unwrap_err();
            assert_eq!(error.code, "invalid_params");
        }
    }
}
