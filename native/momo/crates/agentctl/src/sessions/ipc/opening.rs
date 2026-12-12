//! A page may name a conversation. Its path, kind, saved folder and bot grant
//! must be resolved using the application's index and service identities.
use super::*;
use crate::sessions;

pub async fn native_resume(ctx: &IpcContext, path: &str) -> Result<Value, Fault> {
    let input = serde_json::from_value(json!({
        "profile":ctx.user_data, "bots":binding().bots, "sessionRef":path
    }))
    .map_err(|_| {
        Fault::new(
            "sessions_unavailable",
            "Native session journal root unavailable",
        )
    })?;
    let answer = sessions::blocking(move || sessions::catalog::native_resume(input)).await?;
    let value: Value = serde_json::from_str(answer.result.get()).map_err(Fault::internal)?;
    if value.is_null() {
        return Err(Fault::new(
            "session_not_open",
            "This conversation is available as read-only history.",
        ));
    }
    Ok(value)
}

/// Match the requested file only. A failed read is not an invitation to open in the caller's folder.
pub async fn stored_folder(ctx: &IpcContext, path: &str) -> Result<Value, Fault> {
    if crate::wsl_copy::reference::parse_ref(path).is_some() {
        let profile = ctx
            .user_data
            .clone()
            .ok_or_else(|| Fault::new("wsl_session_unavailable", "WSL host unavailable"))?;
        let path = path.to_owned();
        let registration = sessions::blocking(move || {
            crate::wsl_copy::catalog::lookup(&profile, &path).map_err(sessions::wsl_fault)
        })
        .await?;
        let missing = !tokio::fs::metadata(&registration.cwd)
            .await
            .is_ok_and(|d| d.is_dir());
        return Ok(json!({"kind":"agent","folder":registration.cwd,"missing":missing}));
    }
    let index = binding();
    let path = index.stock_path(path)?;
    let directory = stock(&index, "sessions.list_directory", &path, None).await?;
    let row = directory
        .as_array()
        .ok_or_else(|| Fault::new("sessions_unavailable", "Invalid session directory"))?
        .iter()
        .find(|row| {
            row["path"]
                .as_str()
                .is_some_and(|file| index.resolve(file) == path)
        });
    let Some(row) = row else {
        return Ok(json!({"kind":"agent","folder":null,"missing":false}));
    };
    let params = sessions::KindParams {
        path,
        id: row["id"].as_str().unwrap_or_default().into(),
        kinds: index.kinds,
    };
    let answer = sessions::blocking(move || sessions::kind(&params)).await?;
    let label: Value = serde_json::from_str(answer.result.get()).map_err(Fault::internal)?;
    let folder = row["cwd"].as_str().filter(|cwd| !cwd.is_empty());
    let missing = match folder {
        Some(cwd) => !tokio::fs::metadata(cwd).await.is_ok_and(|d| d.is_dir()),
        None => false,
    };
    Ok(
        json!({"kind": if label["chat"]==true {"chat"} else {"agent"},"folder":folder,"missing":missing,"id":row["id"]}),
    )
}

/// Restore only the folder recorded for a saved stock session. Both desktop
/// opens and paired folder probes use this profile's disk-care records.
pub async fn restore_folder(
    ctx: &IpcContext,
    file: &str,
    info: &mut Value,
    restore: bool,
) -> Result<(), Fault> {
    if info["missing"] == true
        && let Some(folder) = info["folder"].as_str().map(str::to_owned)
        && let Some(profile) = ctx.user_data.as_ref()
        && crate::wsl_copy::reference::parse_ref(file).is_none()
    {
        let saved =
            momo_base::disk::saved_folder(profile.join("disk-care"), folder.clone(), restore).await;
        match saved {
            Err(error) if restore => return Err(error),
            Ok(Some(saved)) => info["saved"] = saved,
            _ => {}
        }
        info["missing"] = json!(!tokio::fs::metadata(&folder).await.is_ok_and(|d| d.is_dir()));
    }
    Ok(())
}

/// A bot grant needs a *confirmed free* journal lease. A malformed header, a
/// worker failure or a missing worker all leave the current tab in place.
pub async fn stock_occupied(path: &str) -> bool {
    let index = binding();
    let (Some(root), Some((host, events)), Ok(path)) = (
        &index.sessions_root,
        crate::stock::desktop(),
        index.stock_path(path),
    ) else {
        return true;
    };
    let params = json!({"sessionsRoot":root,"sessionPath":path,"requireFreeLease":true});
    !matches!(
        crate::stock::request_in_process(
            &events,
            host,
            "sessions.owned",
            &params,
            Duration::from_secs(30)
        )
        .await,
        Ok(Value::Bool(false))
    )
}

/// Reuse the runtime's grant and legacy-chat checks. A page cannot supply a
/// selector, a cwd, a control port or a flag that promotes an ordinary lane.
pub async fn bot_launch(id: &str, path: Option<&str>) -> Result<Value, Fault> {
    let port = binding()
        .control_port
        .ok_or_else(|| Fault::new("routines_unavailable", "Bot service is not available"))?;
    let (id, path) = (id.to_owned(), path.map(str::to_owned));
    sessions::blocking(move || crate::agentctl::runtime::bot_chat_launch(port, id, path)).await
}
