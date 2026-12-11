//! Where this computer transcribes a dictation take (Settings › Dictation; contract `src/shared/transcription-target.ts`),
//! owned by the core (#403; main kept it before, behind `transcription.ipcPort`). The choice and the service live in
//! `<userData>/transcription-target.json` (no key in it); the service's API key in the accounts' secret vault
//! (`accounts/secrets.rs`, `<userData>/accounts/.vault/transcription-openai-compatible.enc`: AES-256-GCM under a master
//! key DPAPI-wrapped on Windows and kept `0600` elsewhere, never a keychain prompt). The key is read only when a take is
//! sent, never returned, logged or put in an error.
//!
//! - `transcription-target:command` (the page's channel): `get`, `save`, `use`, `remove`, answered here.
//! - `transcription.target {userData}` (main's local handlers): `{external}`, whether a take goes to the service. The
//!   local default sends nothing anywhere.
//! - `transcription.take {userData, id, mimeType, timeoutMs, proxyPref}` with the audio as `bin`: the take sent to the
//!   service (`momo_services::transcription::send_take`), ended at once by the caller's cancel (`{"cancel": id}`).
//! - `transcription.adoptLegacyKey {userData, apiKey}`: the one-time move of a key Electron `safeStorage` kept in
//!   `<userData>/transcription-target/openai-compatible.bin` (the core has no keystore of Electron's). A take that finds
//!   only that file answers `transcription_legacy_key`; main decrypts it once (`secret-files.ts`) and hands it here,
//!   which stores it in the vault and deletes the old file (`apiKey: null` drops a file that no longer decrypts).

use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

use momo_base::handle;
use momo_base::relock::Relock;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use url::Url;

use crate::accounts::SecretVault;
use crate::ipc::{Handled, IpcContext};
use crate::server::{Fault, Registry, Reply};

const FILE: &str = "transcription-target.json";
const LEGACY_DIR: &str = "transcription-target";
const LEGACY_FILE: &str = "openai-compatible.bin";
const SECRET_REF: &str = "transcription-openai-compatible";
const SERVICE: &str = "openai-compatible";
const MODEL_MAX: usize = 200;
const KEY_MAX: usize = 4096;
const TRANSCRIPTION_PATH: &str = "/audio/transcriptions";

/// Settings' read-modify-write of the choice and the key, one at a time.
static LOCK: LazyLock<Mutex<()>> = LazyLock::new(Mutex::default);

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Provider {
    base_url: String,
    model: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Stored {
    /// The service is where takes go (only while `provider` is set).
    service: bool,
    provider: Option<Provider>,
}

fn file(user_data: &Path) -> PathBuf {
    user_data.join(FILE)
}

fn legacy_file(user_data: &Path) -> PathBuf {
    user_data.join(LEGACY_DIR).join(LEGACY_FILE)
}

fn vault(user_data: &Path) -> SecretVault {
    SecretVault::in_user_data(user_data)
}

fn invalid(message: impl Into<String>) -> Fault {
    Fault::new("invalid_params", message)
}

/// The stored choice; anything unreadable is the local default (main's `parseStored`).
fn load(user_data: &Path) -> Stored {
    let Ok(text) = std::fs::read_to_string(file(user_data)) else {
        return Stored::default();
    };
    let value: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    let provider = value
        .get("provider")
        .and_then(|provider| serde_json::from_value::<Provider>(provider.clone()).ok());
    Stored {
        service: provider.is_some() && value.get("active").and_then(Value::as_str) == Some(SERVICE),
        provider,
    }
}

fn write(user_data: &Path, stored: &Stored) -> Result<(), Fault> {
    let value = json!({
        "active": if stored.service { SERVICE } else { "local" },
        "provider": stored.provider,
    });
    let mut text =
        serde_json::to_string_pretty(&value).map_err(|e| Fault::new("internal", e.to_string()))?;
    text.push('\n');
    momo_base::disk::tree::write_atomic_if(
        &file(user_data),
        text.as_bytes(),
        Some(0o600),
        0o700,
        &|| true,
    )?;
    Ok(())
}

/// The service's transcription URL from a base like `https://api.groq.com/openai/v1` or the full URL, as
/// `openAiCompatibleTranscriptionUrl` makes it; an error in the words the settings row shows.
fn transcription_url(base_url: &str) -> Result<String, String> {
    let mut url = Url::parse(base_url.trim())
        .map_err(|_| "Enter a full base URL, such as https://api.groq.com/openai/v1".to_owned())?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err("The base URL must start with https:// or http://".into());
    }
    // The key belongs in its own field: a URL's credentials would be echoed by errors and logs.
    if !url.username().is_empty() || url.password().is_some() {
        return Err("Put the key in the API Key field, not in the base URL".into());
    }
    let path = url.path().trim_end_matches('/').to_owned();
    let path = if path.ends_with(TRANSCRIPTION_PATH) {
        path
    } else {
        format!("{path}{TRANSCRIPTION_PATH}")
    };
    url.set_path(&path);
    url.set_fragment(None);
    Ok(url.to_string())
}

/// Whether a saved key may be reused: both base URLs reach the same valid endpoint.
fn same_endpoint(saved: &str, base_url: &str) -> bool {
    matches!((transcription_url(saved), transcription_url(base_url)), (Ok(a), Ok(b)) if a == b)
}

/// A header value the request can carry: visible ASCII only, so a pasted line break never splits it.
fn key_problem(key: &str) -> Option<&'static str> {
    if key.len() > KEY_MAX {
        return Some("The API key is too long");
    }
    (!key.bytes().all(|byte| (0x21..=0x7e).contains(&byte)))
        .then_some("The API key holds spaces or characters a request header cannot carry")
}

/// Drops the key from the vault and the file Electron's `safeStorage` kept it in.
fn forget_key(user_data: &Path) -> Result<(), Fault> {
    vault(user_data)
        .remove(SECRET_REF)
        .map_err(|e| Fault::new("transcription_key", e))?;
    match std::fs::remove_file(legacy_file(user_data)) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(Fault::new(
            "transcription_key",
            format!("The old dictation key file could not be removed: {e}"),
        )),
    }
}

fn state_of(user_data: &Path, stored: &Stored) -> Value {
    let Some(provider) = &stored.provider else {
        return json!({ "active": "local", "provider": null });
    };
    let has_key = vault(user_data).has_secret(SECRET_REF) || legacy_file(user_data).is_file();
    json!({
        "active": if stored.service { SERVICE } else { "local" },
        "provider": {
            "baseUrl": provider.base_url,
            "model": provider.model,
            "hasApiKey": has_key,
            "needsReentry": false,
        },
    })
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct Draft {
    #[serde(default)]
    base_url: Value,
    #[serde(default)]
    model: Value,
    #[serde(default)]
    api_key: Value,
    #[serde(default)]
    clear_api_key: bool,
}

fn text_of(value: &Value) -> String {
    match value {
        Value::String(text) => text.trim().to_owned(),
        Value::Null => String::new(),
        other => other.to_string().trim().to_owned(),
    }
}

/// Saves the service and makes it the target; a key stays only for the same endpoint (see the contract).
fn save(user_data: &Path, draft: Draft) -> Result<Value, Fault> {
    let base_url = text_of(&draft.base_url);
    let model = text_of(&draft.model);
    let api_key = draft
        .api_key
        .as_str()
        .map(str::trim)
        .unwrap_or_default()
        .to_owned();
    transcription_url(&base_url).map_err(invalid)?;
    if model.is_empty() {
        return Err(invalid("Enter the model the service transcribes with"));
    }
    if model.chars().count() > MODEL_MAX {
        return Err(invalid("The model name is too long"));
    }
    if !api_key.is_empty()
        && let Some(problem) = key_problem(&api_key)
    {
        return Err(invalid(problem));
    }
    let _guard = LOCK.relock();
    let previous = load(user_data).provider;
    if !api_key.is_empty() {
        vault(user_data).store(SECRET_REF, &api_key).map_err(|_| {
            Fault::new(
                "transcription_key",
                "This computer cannot store the API key safely",
            )
        })?;
        // The old copy would otherwise outlive the key the person typed now.
        let _ = std::fs::remove_file(legacy_file(user_data));
    } else if draft.clear_api_key
        || previous
            .as_ref()
            .is_none_or(|previous| !same_endpoint(&previous.base_url, &base_url))
    {
        forget_key(user_data)?;
    }
    let stored = Stored {
        service: true,
        provider: Some(Provider { base_url, model }),
    };
    write(user_data, &stored)?;
    Ok(state_of(user_data, &stored))
}

fn use_target(user_data: &Path, target: &str) -> Result<Value, Fault> {
    let _guard = LOCK.relock();
    let mut stored = load(user_data);
    match target {
        "local" => stored.service = false,
        SERVICE if stored.provider.is_some() => stored.service = true,
        SERVICE => return Err(invalid("Set up the transcription service first")),
        _ => return Err(invalid("Invalid transcription target request")),
    }
    write(user_data, &stored)?;
    Ok(state_of(user_data, &stored))
}

fn remove(user_data: &Path) -> Result<Value, Fault> {
    let _guard = LOCK.relock();
    forget_key(user_data)?;
    let stored = Stored::default();
    write(user_data, &stored)?;
    Ok(state_of(user_data, &stored))
}

/// `transcription-target:command`'s request (`TranscriptionTargetRequest`).
fn command(user_data: &Path, request: &Value) -> Result<Value, Fault> {
    match request.get("action").and_then(Value::as_str) {
        Some("get") => Ok(state_of(user_data, &load(user_data))),
        Some("save") if request.get("provider").is_some_and(Value::is_object) => {
            let draft = serde_json::from_value(request["provider"].clone())
                .map_err(|_| invalid("Invalid transcription target request"))?;
            save(user_data, draft)
        }
        Some("use") => use_target(
            user_data,
            request
                .get("target")
                .and_then(Value::as_str)
                .unwrap_or_default(),
        ),
        Some("remove") => remove(user_data),
        _ => Err(invalid("Invalid transcription target request")),
    }
}

pub fn ipc_command(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let user_data = ctx.user_data.ok_or_else(|| {
            Fault::new(
                "transcription_unavailable",
                "Dictation settings are not available yet",
            )
        })?;
        let request = args.into_iter().next().unwrap_or(Value::Null);
        momo_base::server::on_pool(
            move || command(&user_data, &request),
            "transcription settings panicked",
        )
        .await?
        .map(Some)
    })
}

/// The `Authorization` header of the next take: None without a key; `transcription_legacy_key` while the key is still
/// only in Electron's file.
fn authorization(user_data: &Path) -> Result<Option<String>, Fault> {
    match vault(user_data).load(SECRET_REF) {
        Ok(Some(key)) if !key.trim().is_empty() => Ok(Some(format!("Bearer {}", key.trim()))),
        Ok(_) if legacy_file(user_data).is_file() => Err(Fault::new(
            "transcription_legacy_key",
            "The dictation key is still in the old keystore file",
        )),
        Ok(_) => Ok(None),
        Err(_) => Err(Fault::new(
            "transcription_auth",
            "The transcription service's API key cannot be read on this computer; enter it again in Settings › Dictation",
        )),
    }
}

/// Stores a key main decrypted from Electron's file (when none is in the vault yet) and deletes that file.
fn adopt_legacy_key(user_data: &Path, api_key: Option<&str>) -> Result<bool, Fault> {
    let _guard = LOCK.relock();
    let vault = vault(user_data);
    let key = api_key
        .map(str::trim)
        .filter(|key| !key.is_empty() && key_problem(key).is_none());
    let adopted = match key {
        Some(key) if load(user_data).provider.is_some() && !vault.has_secret(SECRET_REF) => {
            vault.store(SECRET_REF, key).map_err(|_| {
                Fault::new(
                    "transcription_key",
                    "This computer cannot store the API key safely",
                )
            })?;
            true
        }
        _ => false,
    };
    match std::fs::remove_file(legacy_file(user_data)) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            return Err(Fault::new(
                "transcription_key",
                format!("The old dictation key file could not be removed: {e}"),
            ));
        }
    }
    Ok(adopted)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Where {
    user_data: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TakeParams {
    user_data: String,
    #[serde(default)]
    mime_type: Option<String>,
    timeout_ms: u64,
    #[serde(default)]
    proxy_pref: Value,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AdoptParams {
    user_data: String,
    #[serde(default)]
    api_key: Option<String>,
}

fn user_data_of(path: &str) -> Result<PathBuf, Fault> {
    let path = PathBuf::from(path);
    if path.as_os_str().is_empty() || !path.is_absolute() {
        return Err(invalid("userData must be an absolute path"));
    }
    Ok(path)
}

fn not_set_up() -> Fault {
    Fault::new(
        "transcription_not_set_up",
        "Choose a transcription service in Settings › Dictation",
    )
}

pub fn register(registry: &mut Registry) {
    handle!(registry, "transcription.target", |call| async move {
        let params: Where = call.params()?;
        let stored = load(&user_data_of(&params.user_data)?);
        Reply::json(&json!({ "external": stored.service }))
    });
    handle!(registry, "transcription.take", |call| async move {
        let params: TakeParams = call.params()?;
        let user_data = user_data_of(&params.user_data)?;
        let stored = load(&user_data);
        let provider = stored
            .provider
            .filter(|_| stored.service)
            .ok_or_else(not_set_up)?;
        let url = transcription_url(&provider.base_url).map_err(invalid)?;
        let take = momo_services::transcription::Take {
            url,
            model: provider.model,
            mime_type: params.mime_type,
            authorization: authorization(&user_data)?,
            timeout_ms: params.timeout_ms,
            proxy_pref: params.proxy_pref,
        };
        let audio = call.bin.as_deref().unwrap_or_default();
        let text = tokio::select! {
            outcome = momo_services::transcription::send_take(&take, audio) => outcome?,
            () = call.scope.on_cancel() => return Err(Fault::new("transcription_cancelled", "The transcription was cancelled")),
        };
        Reply::json(&json!({ "text": text }))
    });
    handle!(
        registry,
        "transcription.adoptLegacyKey",
        |call| async move {
            let params: AdoptParams = call.params()?;
            let user_data = user_data_of(&params.user_data)?;
            let adopted = momo_base::server::on_pool(
                move || adopt_legacy_key(&user_data, params.api_key.as_deref()),
                "transcription key move panicked",
            )
            .await??;
            Reply::json(&json!({ "adopted": adopted }))
        }
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "sk-test-transcription-secret-42";

    fn dir() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    fn save_draft(
        user_data: &Path,
        base_url: &str,
        model: &str,
        api_key: Option<&str>,
    ) -> Result<Value, Fault> {
        command(
            user_data,
            &json!({ "action": "save", "provider": { "baseUrl": base_url, "model": model, "apiKey": api_key } }),
        )
    }

    #[test]
    fn makes_the_transcription_url_as_the_page_does() {
        assert_eq!(
            transcription_url(" https://api.groq.com/openai/v1/// ").unwrap(),
            "https://api.groq.com/openai/v1/audio/transcriptions"
        );
        assert_eq!(
            transcription_url("http://127.0.0.1:9/v1/audio/transcriptions#x").unwrap(),
            "http://127.0.0.1:9/v1/audio/transcriptions"
        );
        for bad in [
            "ftp://example.com/v1",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "example.com",
        ] {
            assert!(transcription_url(bad).is_err(), "{bad}");
        }
        assert!(
            transcription_url("https://user:pw@example.com/v1")
                .unwrap_err()
                .contains("API Key field")
        );
        assert!(same_endpoint(
            "https://api.example.com/v1/",
            "https://api.example.com/v1"
        ));
        assert!(!same_endpoint(
            "https://api.example.com/v1",
            "https://evil.example.net/v1"
        ));
    }

    #[test]
    fn keeps_the_key_out_of_state_and_the_file_and_only_for_its_endpoint() {
        let dir = dir();
        let user_data = dir.path();
        assert_eq!(
            command(user_data, &json!({"action": "get"})).unwrap(),
            json!({"active": "local", "provider": null})
        );
        let state = save_draft(
            user_data,
            "https://api.example.com/v1/",
            " whisper-1 ",
            Some(KEY),
        )
        .unwrap();
        assert_eq!(
            state,
            json!({"active": "openai-compatible", "provider": {"baseUrl": "https://api.example.com/v1/", "model": "whisper-1", "hasApiKey": true, "needsReentry": false}})
        );
        assert!(!state.to_string().contains(KEY));
        assert!(
            !std::fs::read_to_string(file(user_data))
                .unwrap()
                .contains(KEY)
        );
        let sealed = std::fs::read(
            vault(user_data)
                .vault_dir()
                .join(format!("{SECRET_REF}.enc")),
        )
        .unwrap();
        assert!(!String::from_utf8_lossy(&sealed).contains(KEY));
        assert_eq!(
            authorization(user_data).unwrap(),
            Some(format!("Bearer {KEY}"))
        );

        // Same endpoint without a key keeps it; another server never gets it.
        let kept = save_draft(user_data, "https://api.example.com/v1", "whisper-2", None).unwrap();
        assert_eq!(kept["provider"]["hasApiKey"], true);
        let moved =
            save_draft(user_data, "https://evil.example.net/v1", "whisper-2", None).unwrap();
        assert_eq!(moved["provider"]["hasApiKey"], false);
        assert_eq!(authorization(user_data).unwrap(), None);

        assert_eq!(
            command(user_data, &json!({"action": "use", "target": "local"})).unwrap()["active"],
            "local"
        );
        assert!(!load(user_data).service);
        assert_eq!(
            command(user_data, &json!({"action": "remove"})).unwrap(),
            json!({"active": "local", "provider": null})
        );
    }

    #[test]
    fn refuses_bad_addresses_models_keys_and_requests() {
        let dir = dir();
        let user_data = dir.path();
        assert!(
            save_draft(user_data, "https://example.com/v1", "", None)
                .unwrap_err()
                .message
                .contains("model")
        );
        assert!(
            save_draft(
                user_data,
                "https://example.com/v1",
                "m",
                Some("sk-a\r\nx: y")
            )
            .unwrap_err()
            .message
            .contains("header")
        );
        assert!(save_draft(user_data, "https://user:pw@example.com/v1", "m", None).is_err());
        let refused = command(
            user_data,
            &json!({"action": "use", "target": "openai-compatible"}),
        )
        .unwrap_err();
        assert!(refused.message.contains("Set up"));
        assert!(command(user_data, &json!({"action": "nope"})).is_err());
        assert!(!file(user_data).exists());
    }

    #[test]
    fn moves_a_key_from_electrons_file_once() {
        let dir = dir();
        let user_data = dir.path();
        // A choice and an encrypted key as main left them before #403.
        std::fs::write(
            file(user_data),
            r#"{"active": "openai-compatible", "provider": {"baseUrl": "https://api.example.com/v1", "model": "whisper-1"}}"#,
        )
        .unwrap();
        std::fs::create_dir_all(user_data.join(LEGACY_DIR)).unwrap();
        std::fs::write(legacy_file(user_data), "c2VhbGVk").unwrap();
        assert_eq!(
            command(user_data, &json!({"action": "get"})).unwrap()["provider"]["hasApiKey"],
            true
        );
        assert_eq!(
            authorization(user_data).unwrap_err().code,
            "transcription_legacy_key"
        );

        assert!(adopt_legacy_key(user_data, Some(KEY)).unwrap());
        assert!(!legacy_file(user_data).exists());
        assert_eq!(
            authorization(user_data).unwrap(),
            Some(format!("Bearer {KEY}"))
        );
        // A second (late) move never replaces the key the vault holds.
        assert!(!adopt_legacy_key(user_data, Some("sk-other")).unwrap());
        assert_eq!(
            authorization(user_data).unwrap(),
            Some(format!("Bearer {KEY}"))
        );
    }

    #[test]
    fn drops_an_electron_file_that_no_longer_decrypts() {
        let dir = dir();
        let user_data = dir.path();
        save_draft(user_data, "https://api.example.com/v1", "whisper-1", None).unwrap();
        std::fs::create_dir_all(user_data.join(LEGACY_DIR)).unwrap();
        std::fs::write(legacy_file(user_data), "garbage").unwrap();
        assert!(!adopt_legacy_key(user_data, None).unwrap());
        assert!(!legacy_file(user_data).exists());
        assert_eq!(authorization(user_data).unwrap(), None);
        assert_eq!(
            command(user_data, &json!({"action": "get"})).unwrap()["provider"]["hasApiKey"],
            false
        );
    }

    #[test]
    fn a_new_key_or_remove_retires_electrons_file() {
        let dir = dir();
        let user_data = dir.path();
        save_draft(user_data, "https://api.example.com/v1", "whisper-1", None).unwrap();
        std::fs::create_dir_all(user_data.join(LEGACY_DIR)).unwrap();
        std::fs::write(legacy_file(user_data), "old").unwrap();
        save_draft(
            user_data,
            "https://api.example.com/v1",
            "whisper-1",
            Some(KEY),
        )
        .unwrap();
        assert!(!legacy_file(user_data).exists());
        std::fs::write(legacy_file(user_data), "old").unwrap();
        command(user_data, &json!({"action": "remove"})).unwrap();
        assert!(!legacy_file(user_data).exists());
        assert!(!vault(user_data).has_secret(SECRET_REF));
    }
}
