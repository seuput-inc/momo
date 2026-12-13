//! Stock's sealed profile credentials and Antigravity image ACP client live in Bun.
//! This single-use process has no control socket and cannot stall the session index.
use super::{AUTH, Arguments, BackendId, Error, RegisteredAccount, UNSUPPORTED, route_error};
use crate::{accounts::AccountRegistry, agent::backends::detect, stock};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::json;
use std::{collections::BTreeMap, process::Stdio, time::Duration};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

pub(super) async fn run(
    registry: &AccountRegistry,
    account: &RegisteredAccount,
    provider: &str,
    model: &str,
    args: &Arguments,
    references: &[(&str, Vec<u8>)],
) -> Result<Vec<u8>, Error> {
    let unsupported = || route_error(UNSUPPORTED);
    let auth = || route_error(AUTH);
    let failed = || {
        route_error("The image request failed. Check the selected model and its image permissions.")
    };
    let (size, ratio) = if matches!(provider, "google" | "google-ai-ultra" | "antigravity-cli") {
        let (tier, ratio) = super::image_http::google_size(
            args.size.as_deref(),
            args.aspect_ratio.as_deref(),
            false,
        )?;
        (tier, ratio)
    } else {
        (args.size.as_deref(), args.aspect_ratio.as_deref())
    };
    let runtime = stock::image_runtime().await.ok_or_else(unsupported)?;
    let temp = tempfile::tempdir().map_err(|_| failed())?;
    let mut env = BTreeMap::new();
    detect::with_host_tool_env(&mut env).await;
    env.insert("PATH".into(), runtime.path);
    env.insert("OMP_PACKAGE_ROOT".into(), runtime.package);
    let mut grant = None;
    let mut agent_dir = None;
    if account.backend == BackendId::Omp {
        let session = registry.resolve_session(&account.id).map_err(|_| auth())?;
        let dir = session
            .isolated_env
            .get("OMP_AGENT_DIR")
            .cloned()
            .or_else(|| {
                registry
                    .effective_host_home()
                    .map(|h| h.join(".omp").join("agent").to_string_lossy().into_owned())
            })
            .ok_or_else(auth)?;
        env.insert("OMP_AGENT_DIR".into(), dir.clone());
        env.insert("PI_CODING_AGENT_DIR".into(), dir.clone());
        agent_dir = Some(dir);
    } else {
        env.insert(
            "PI_CODING_AGENT_DIR".into(),
            temp.path().join("agent").to_string_lossy().into_owned(),
        );
        grant = Some(
            registry
                .resolve_antigravity_secret(&account.id)
                .ok()
                .flatten()
                .ok_or_else(auth)?,
        );
    }
    if provider == "antigravity-cli" {
        let binary = detect::detect_cli(super::AGY)
            .binary_path
            .ok_or_else(unsupported)?;
        env.insert("PI_AGY_PATH".into(), binary.to_string_lossy().into_owned());
        // Stock stages the CLI login under the config root. Remove it with this call.
        for key in ["HOME", "USERPROFILE", "XDG_DATA_HOME"] {
            env.insert(key.into(), temp.path().to_string_lossy().into_owned());
        }
        env.insert("PI_CONFIG_DIR".into(), ".omp".into());
    }
    let spec = detect::CliCommandSpec::new(
        runtime.bun,
        vec![runtime.script.to_string_lossy().into_owned()],
        cfg!(windows),
    );
    let mut cmd = detect::build_tokio_command(
        &spec,
        Some(temp.path()),
        &env,
        &["PI_PROFILE", "OMP_PROFILE", "CLAUDECODE"],
    );
    cmd.stderr(Stdio::null());
    let (mut child, mut tree) =
        detect::spawn_managed_child(&mut cmd, "image generation").map_err(|_| unsupported())?;
    let mut input = serde_json::to_vec(&json!({
        "provider":provider, "id":model, "agentDir":agent_dir, "grant":grant,
        "request":{"prompt":args.prompt,"count":1,"aspectRatio":ratio,"imageSize":size,
            "inputImages":references.iter().map(|(mime,data)|json!({"mimeType":mime,"data":STANDARD.encode(data)})).collect::<Vec<_>>()}
    })).map_err(|_| failed())?;
    input.push(b'\n');
    let result = tokio::time::timeout(Duration::from_secs(300), async {
        let mut stdin = child.stdin.take().ok_or_else(failed)?;
        stdin.write_all(&input).await.map_err(|_| failed())?;
        drop(input);
        let mut bytes = Vec::new();
        child
            .stdout
            .take()
            .ok_or_else(failed)?
            .take(64 * 1024 * 1024)
            .read_to_end(&mut bytes)
            .await
            .map_err(|_| failed())?;
        let value: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| failed())?;
        if let Some(status) = value["status"].as_u64().and_then(|v| u16::try_from(v).ok()) {
            return Err(super::image_http::rejected(status));
        }
        STANDARD
            .decode(value["data"].as_str().ok_or_else(failed)?)
            .map_err(|_| failed())
    })
    .await;
    tree.terminate_and_wait(&mut child).await;
    result.map_err(|_| route_error("The image request timed out."))?
}
