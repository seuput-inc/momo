//! OpenAI Sound runs on a registered ChatGPT subscription regardless of the
//! caller's chat backend. Only discovery may move to a different account.
use super::{
    backends::{
        codex_cli::isolated_apps_server,
        codex_shared::{CodexAppServerIo, CodexServerLease, CodexSharedServerPool},
    },
    media_output::Output,
    types::{AgentError, BackendId, ProviderCliKind},
};
use crate::{
    accounts::{AccountRegistry, AccountStatus, AccountStorageSummary},
    http,
    usage::{active::proxy_for, rotation},
};
use serde::Deserialize;
use serde_json::json;
use std::{
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, LazyLock},
    time::Duration,
};
use tokio::time::timeout;

mod rpc;
mod wav;

const ACCOUNT: &str = "OpenAI Sound needs a ChatGPT subscription. Sign in to Codex in Momo Settings › Accounts and enable the account.";
const ACCESS: &str = "This ChatGPT account cannot use Sound. Check your plan and access in Codex.";
const PLUGIN: &str = "Sound is unavailable on the signed-in accounts. Check that the Sound plugin is installed and enabled in Codex.";
const QUOTA: &str =
    "The Sound usage limit has been reached. Check your ChatGPT subscription limits.";
const TIMEOUT: &str = "Sound timed out. Completion could not be confirmed. Check your Sound history before requesting another clip.";
const DISCOVERY_TIMEOUT: &str =
    "Connecting to Sound timed out. Check your Codex connection and try again.";
const DOWNLOAD_TIMEOUT: &str = "The WAV download timed out. Check the clip in your Sound history.";
const CONNECT: &str = "Could not connect to OpenAI Sound. Check your Codex sign-in and connection.";
const DOWNLOAD: &str =
    "Could not download the original WAV from Sound. Check the clip in your Sound history.";
const VOICE: &str = "Sound needs an available voice for speech. Check the selected voice_id or use the public voice library.";
const INVALID: &str = "Sound returned an invalid recording. Check the clip in your Sound history.";
const SAVE: &str =
    "Could not save the recording. Check the working folder and available disk space.";
type SoundResult<T> = Result<T, &'static str>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Arguments {
    prompt: String,
    seconds: Option<f64>,
    transcript: Option<String>,
    voice_id: Option<String>,
    output_path: Option<String>,
}

impl Arguments {
    fn seconds(&self) -> f64 {
        self.seconds.unwrap_or(5.)
    }

    fn prepare(&self, cwd: &Path) -> Result<Output, String> {
        let seconds = self.seconds();
        if !(0.1..=180.).contains(&seconds) || (seconds * 10.).fract() != 0. {
            return Err("Choose 0.1 to 180 seconds in steps of 0.1.".into());
        }
        if self.prompt.trim().is_empty() || self.prompt.encode_utf16().count() > 4000 {
            return Err("Describe the sound in 1 to 4000 characters.".into());
        }
        if let Some(text) = &self.transcript {
            if text.trim().is_empty() || text.encode_utf16().count() > 8000 {
                return Err("Provide 1 to 8000 characters of speech in transcript.".into());
            }
            if self.voice_id.as_deref().is_some_and(|id| !valid_voice(id)) {
                return Err(VOICE.into());
            }
        } else if self.voice_id.is_some() {
            return Err("Include the exact transcript when selecting a voice.".into());
        }
        let output = Output::prepare(cwd, self.output_path.as_deref())?;
        if output.path.as_ref().is_some_and(|path| {
            !path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("wav"))
        }) {
            return Err("Choose a new .wav file in this working folder.".into());
        }
        Ok(output)
    }
}

fn valid_voice(id: &str) -> bool {
    id.len() <= 256
        && id.strip_prefix("voice_").is_some_and(|value| {
            !value.is_empty()
                && value
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
        })
}

async fn download(user_data: &Path, url: &str) -> SoundResult<Vec<u8>> {
    // Keep the signature out of proxy discovery, redirects and tool results.
    let proxy = proxy_for(user_data, url.split_once('?').map_or(url, |(path, _)| path)).await;
    let response = http::send_once(http::Request {
        url,
        headers: &[],
        body: None,
        proxy: proxy.as_deref(),
    })
    .await
    .map_err(|_| DOWNLOAD)?;
    match response.status {
        200 => Ok(response.body),
        429 => Err(QUOTA),
        _ => Err(DOWNLOAD),
    }
}

pub async fn generate(
    registry: &AccountRegistry,
    cwd: &Path,
    process_tag: Option<&str>,
    args: Arguments,
) -> Result<String, String> {
    static POOL: LazyLock<Arc<CodexSharedServerPool>> =
        LazyLock::new(|| CodexSharedServerPool::new(CodexAppServerIo::Spawn, Duration::ZERO));
    generate_with(
        registry,
        cwd,
        args,
        |account, scratch| async move {
            isolated_apps_server(&POOL, &account, &scratch, process_tag).await
        },
        |url| async move { download(registry.user_data(), &url).await },
    )
    .await
}

async fn generate_with<Connect, Fetch>(
    registry: &AccountRegistry,
    cwd: &Path,
    args: Arguments,
    connect: impl Fn(String, PathBuf) -> Connect,
    fetch: impl FnOnce(String) -> Fetch,
) -> Result<String, String>
where
    Connect: Future<Output = Result<Arc<CodexServerLease>, AgentError>> + Send,
    Fetch: Future<Output = SoundResult<Vec<u8>>> + Send,
{
    let output = args.prepare(cwd)?;
    let accounts = registry
        .list_with_catalog_refresh(false)
        .map_err(|_| ACCOUNT)?
        .accounts;
    // Rotation prunes usage for unregistered accounts. Keep the whole registry in
    // its snapshot and exclude ineligible or already tried accounts separately.
    let (mut candidates, excluded): (Vec<_>, Vec<_>) = accounts.iter().partition(|a| {
        a.enabled
            && a.status == AccountStatus::Ready
            && a.backend == BackendId::ProviderCli(ProviderCliKind::Codex)
            && matches!(
                a.storage,
                AccountStorageSummary::ManagedCliHome { isolated: true }
            )
    });
    let mut selection = rotation::Request {
        phase: Some(rotation::RotationPhase::Spawn),
        exclude_account_ids: excluded.into_iter().map(|a| a.id.clone()).collect(),
        ..Default::default()
    };
    let scratch = tempfile::Builder::new()
        .prefix("momo-sound-")
        .tempdir()
        .map_err(|_| SAVE)?;
    let mut unavailable = ACCOUNT;
    while let Some(first) = candidates.first() {
        selection.account_id.clone_from(&first.id);
        let decision = rotation::registered_on_provider(registry, &accounts, &selection)
            .map_err(|_| ACCOUNT)?;
        if decision["action"] == "stop" {
            return Err(QUOTA.into());
        }
        let id = decision["accountId"].as_str().unwrap_or(&first.id);
        let index = candidates.iter().position(|a| a.id == id).ok_or(ACCOUNT)?;
        let account_id = candidates.remove(index).id.clone();
        selection.exclude_account_ids.push(account_id.clone());
        let Some(_profile) = registry.use_profile(&account_id) else {
            continue;
        };
        let lease = match connect(account_id.clone(), scratch.path().to_owned()).await {
            Ok(lease) => lease,
            Err(AgentError::InvalidSpec { .. }) => continue,
            Err(AgentError::Timeout { .. }) => return Err(DISCOVERY_TIMEOUT.into()),
            Err(e) => return Err(rpc::explain(e).into()),
        };
        // This server belongs to just this request. Drain even on cancellation.
        lease.drain_server();
        let ready = timeout(
            Duration::from_secs(60),
            rpc::prepare(&lease, scratch.path(), &args),
        )
        .await
        .unwrap_or(Err(DISCOVERY_TIMEOUT));
        let request = match ready {
            Ok(request) => request,
            Err(reason) => {
                lease.release_and_wait_if_shutting_down().await;
                if reason == TIMEOUT {
                    return Err(DISCOVERY_TIMEOUT.into());
                }
                if matches!(reason, ACCOUNT | ACCESS | PLUGIN | QUOTA | VOICE) {
                    unavailable = reason;
                    continue;
                }
                return Err(reason.into());
            }
        };
        // Once submitted, an uncertain result must never lead to a second render.
        let result = request.render(&lease).await;
        lease.release_and_wait_if_shutting_down().await;
        let track = result?;
        let bytes = timeout(Duration::from_secs(60), fetch(track.url))
            .await
            .map_err(|_| DOWNLOAD_TIMEOUT)??;
        if bytes.len() != track.size {
            return Err(INVALID.into());
        }
        return tokio::task::spawn_blocking(move || {
            let audio = wav::inspect(&bytes)?;
            let (path, size) = output.save("sound", "wav", |file| file.write_all(&bytes))?;
            let mut result = json!({
                "path": path, "bytes": size, "duration": audio.seconds,
                "format": "wav", "mimeType": "audio/wav", "encoding": "PCM",
                "sampleRate": audio.rate, "bitsPerSample": audio.bits, "channels": audio.channels,
                "generation_id": track.id, "accountId": account_id, "provider": "OpenAI Sound",
            });
            if let Some(voice) = track.voice {
                result["voice_id"] = json!(voice);
            }
            Ok(result.to_string())
        })
        .await
        .map_err(|_| SAVE)?;
    }
    Err(unavailable.into())
}

#[cfg(test)]
mod tests;
