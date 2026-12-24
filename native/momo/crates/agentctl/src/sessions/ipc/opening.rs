//! A page may name a conversation. Its path, kind, saved folder and bot grant
//! must be resolved using the application's index and service identities.
use super::*;
use crate::agentctl::service::host::windows_session_path;
use crate::sessions;

/// The client can check the wire spelling, but only the owner can check
/// membership in its actual sessions root through the stock worker.
pub fn stock_file(path: &str) -> bool {
    local_file(path, !path.starts_with('/') || path.starts_with("//")).is_some()
}

pub(super) fn local_file(path: &str, windows: bool) -> Option<String> {
    if windows {
        if !path.rsplit_once('.')?.1.eq_ignore_ascii_case("jsonl") {
            return None;
        }
        return windows_session_path(path);
    }
    (path.starts_with('/')
        && !path.starts_with("//")
        && path.ends_with(".jsonl")
        && !path.contains('\0')
        && !path.split('/').any(|part| matches!(part, "." | "..")))
    .then(|| momo_base::fs::path::resolve(false, path, ""))
}

pub async fn native_resume(
    ctx: &IpcContext,
    path: &str,
) -> Result<crate::agent::ResumeHandle, Fault> {
    let input = serde_json::from_value(json!({
        "profile":ctx.user_data, "bots":binding().bots, "sessionRef":path
    }))
    .map_err(|_| {
        Fault::new(
            "sessions_unavailable",
            "Native session journal root unavailable",
        )
    })?;
    sessions::blocking(move || sessions::catalog::tab_resume(input))
        .await?
        .ok_or_else(|| {
            Fault::new(
                "session_not_open",
                "This conversation is available as read-only history.",
            )
        })
}

/// What an open needs of a saved session: stock's row, but for a session whose header says it here.
async fn header_row(index: &Binding, path: &str) -> Result<Option<Value>, Fault> {
    if let Some(root) = index.sessions_root.clone() {
        let file = PathBuf::from(path);
        let read = sessions::blocking(move || Ok(sessions::stored::header(&root, &file))).await?;
        if let Some(header) = read {
            return Ok(Some(json!({"path":path,"id":header.id,"cwd":header.cwd})));
        }
    }
    stock_row(index, path).await
}

pub(super) async fn stock_row(index: &Binding, path: &str) -> Result<Option<Value>, Fault> {
    let rows = stock(index, "sessions.row", path, None).await?;
    Ok(rows
        .as_array()
        .ok_or_else(|| Fault::new("sessions_unavailable", "Invalid session row"))?
        .iter()
        .find(|row| {
            row["path"]
                .as_str()
                .is_some_and(|file| local_file(file, cfg!(windows)).as_deref() == Some(path))
        })
        .cloned())
}

/// Isolated omp accounts store their journals outside the default index. Resolve
/// the root on the owner for both the header read and the subsequent lease probe.
async fn stock_target(path: &str) -> Result<(Binding, String), Fault> {
    let invalid = || Fault::new("invalid_session_path", "Invalid session path");
    let path = local_file(path, cfg!(windows)).ok_or_else(invalid)?;
    let index = binding();
    sessions::blocking(move || {
        let profile = index.profile.clone();
        let index =
            lifecycle::stock_index(index, profile.as_deref(), &path)?.ok_or_else(invalid)?;
        Ok((index, path))
    })
    .await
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
    let (index, path) = stock_target(path).await?;
    let Some(row) = header_row(&index, &path).await? else {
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
    // Verbatim paths do not interpret '/' as a separator on Windows. Use the
    // same checked spelling for the directory probe and the eventual tab.
    #[cfg(windows)]
    let folder = folder
        .map(|cwd| {
            windows_session_path(cwd)
                .ok_or_else(|| Fault::new("invalid_session_path", "Invalid session path"))
        })
        .transpose()?;
    #[cfg(windows)]
    let folder = folder.as_deref();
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

pub async fn stock_lease_params(path: &str, bot: bool) -> Result<Value, Fault> {
    let (index, path) = stock_target(path).await?;
    let mut params = stock_params(&index, &path)?;
    params["requireFreeLease"] = json!(bot);
    Ok(params)
}

/// A bot grant needs a *confirmed free* journal lease. A malformed header, a
/// worker failure or a missing worker all leave the current tab in place.
pub async fn stock_occupied(path: &str) -> bool {
    let (Some((host, events)), Ok(params)) = (
        crate::stock::desktop(),
        stock_lease_params(path, true).await,
    ) else {
        return true;
    };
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_stock_paths_are_checked_before_normalization_on_either_platform() {
        let file = r"C:\Users\admin\.momo\bots\스풋\chat.jsonl";
        for spelling in [
            file,
            r"c:/Users\admin/.momo\bots/스풋/chat.jsonl",
            r"\\?\C:\Users\admin\.momo\bots\스풋\chat.jsonl",
        ] {
            assert!(stock_file(spelling));
            assert_eq!(local_file(spelling, true).as_deref(), Some(file));
            assert_eq!(local_file(spelling, false), None);
        }
        assert!(stock_file(r"C:\sessions\chat.JSONL"));
        assert!(stock_file(r"\\?\UNC\host\share\chat.jsonl"));
        assert!(!stock_file("/sessions/chat.JSONL"));
        for bad in [
            r"C:chat.jsonl",
            r"C:\work\../chat.jsonl",
            r"\\?\c:\bots\..\chat.jsonl",
            r"\\.\pipe\chat.jsonl",
            r"\\?\GLOBALROOT\chat.jsonl",
            r"C:\bots\chat:stream.jsonl",
            "momo-journal:codex:../chat.jsonl",
            "/sessions/../chat.jsonl",
            "chat.jsonl",
            "momo-journal:codex:thread",
        ] {
            assert!(!stock_file(bad), "{bad}");
        }
    }
}
