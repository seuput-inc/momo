//! The accounts routines and bots read with a secret, owned by the core (#408; main kept them behind
//! `routines.ipcPort` with each secret in Electron `safeStorage`, `secret-files.ts`):
//!
//! - `mail.rs`: the owner's mailboxes for email routines (`mail-accounts:command`, `<userData>/mail-accounts.json`).
//! - `trackers.rs`: the Linear and Jira connections of Agents › GitHub (`trackers:command`, `trackers:accounts`,
//!   `<userData>/trackers.json`).
//! - `bot_connectors.rs`: messaging bots, Slack apps and Google sign-ins (`bot-connectors:command`,
//!   `<userData>/bot-connectors.json`).
//!
//! No file holds a secret: each lives in the accounts' secret vault (`momo_agent::accounts::SecretVault`,
//! `<userData>/accounts/.vault/<store>-<id>.enc`: AES-256-GCM under a master key DPAPI-wrapped on Windows and kept `0600`
//! elsewhere, never a keychain prompt). A secret is read only when it is used (a login, a request, one reply), and is
//! never returned to a page, logged or put in an error. What reads them (the routines' `email`, `slack`, `linear` and
//! `google` asks, a bot's reply through its connector, a Slack call's signature and a thread chat's post) asks
//! [`routine_value`], [`connector_credential`] and [`slack_tokens`] here instead of main.
//!
//! Before #408 each secret was `<userData>/<legacy dir>/<id>.bin`, encrypted by Electron `safeStorage`, which the core
//! cannot open. Main hands each such file over once at its start (`routine-secrets.ts`, `routines.adoptLegacySecrets
//! {userData, store, secrets: [{id, secret|null}]}`): the core stores it in the vault and deletes the file (`null`: the
//! file no longer decrypts and is dropped). A file the keystore would ask for is left for a later start; until then
//! its account reads as one whose secret must be entered again (`needsReentry`).

use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, RwLock};

use serde::Deserialize;
use serde_json::{Value, json};

use crate::accounts::SecretVault;
use crate::relock::Relock;
use crate::server::{Fault, Registry, Reply};

pub mod bot_connectors;
pub mod mail;
#[cfg(test)]
mod tests;
pub mod trackers;

/// An email routine's account naming a bot's Google sign-in (`GMAIL_ACCOUNT`, `google:<email>`).
const GMAIL: &str = "google:";

/// `<userData>`, from the shell's `ipc.start`: what the routines and the bots' replies read the accounts from.
static USER_DATA: RwLock<Option<PathBuf>> = RwLock::new(None);

/// Each store's read-modify-write of its file, one at a time.
static LOCK: LazyLock<Mutex<()>> = LazyLock::new(Mutex::default);

/// Records `<userData>` (`ipc.start`).
pub fn configure_user_data(dir: &Path) {
    *USER_DATA.write().unwrap_or_else(|e| e.into_inner()) = Some(dir.to_owned());
}

/// `<userData>` once the shell named it.
pub fn user_data() -> Option<PathBuf> {
    USER_DATA.read().unwrap_or_else(|e| e.into_inner()).clone()
}

fn lock() -> std::sync::MutexGuard<'static, ()> {
    LOCK.relock()
}

/// The parity sheet's launch (`MOMO_TEST_KEYCHAIN_WOULD_ASK=1`): a mailbox's saved password reads as one that must be
/// entered again, as an unread keychain item read before #408.
fn test_would_ask() -> bool {
    std::env::var("MOMO_TEST_KEYCHAIN_WOULD_ASK").is_ok_and(|value| value == "1")
}

/// Why a stored secret cannot be used: none stored, its legacy file is still waiting to move, or the vault cannot read
/// it here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unread {
    Missing,
    Reentry,
    Unreadable,
}

/// One store's secrets: `<store>-<id>` in the vault, and the legacy `<userData>/<dir>/<id>.bin` Electron kept.
pub(crate) struct Secrets {
    vault: SecretVault,
    prefix: &'static str,
    legacy: PathBuf,
}

/// The id as a file and a vault name keep it (`secret-files.ts`: `id.replace(/[^\w-]/g, "")`).
fn clean(id: &str) -> String {
    id.chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
        .collect()
}

impl Secrets {
    pub(crate) fn new(user_data: &Path, store: Store) -> Self {
        Self {
            vault: SecretVault::in_user_data(user_data),
            prefix: store.prefix(),
            legacy: user_data.join(store.legacy_dir()),
        }
    }

    fn reference(&self, id: &str) -> String {
        format!("{}-{}", self.prefix, clean(id))
    }

    fn legacy_file(&self, id: &str) -> PathBuf {
        self.legacy.join(format!("{}.bin", clean(id)))
    }

    /// A secret is in the vault for `id`.
    pub(crate) fn has(&self, id: &str) -> bool {
        self.vault.has_secret(&self.reference(id))
    }

    /// Only Electron's file holds `id`'s secret: it must be entered again (or move at a later start).
    pub(crate) fn needs_reentry(&self, id: &str) -> bool {
        !self.has(id) && self.legacy_file(id).is_file()
    }

    pub(crate) fn save(&self, id: &str, secret: &str) -> Result<(), Fault> {
        self.vault.store(&self.reference(id), secret).map_err(|_| {
            Fault::new(
                "secret_store",
                "This computer cannot store a password safely",
            )
        })?;
        // The old copy would otherwise outlive the secret the person entered now.
        let _ = std::fs::remove_file(self.legacy_file(id));
        Ok(())
    }

    pub(crate) fn read(&self, id: &str) -> Result<String, Unread> {
        match self.vault.load(&self.reference(id)) {
            Ok(Some(secret)) if !secret.is_empty() => Ok(secret),
            Ok(_) if self.legacy_file(id).is_file() => Err(Unread::Reentry),
            Ok(_) => Err(Unread::Missing),
            Err(_) => Err(Unread::Unreadable),
        }
    }

    pub(crate) fn remove(&self, id: &str) {
        let _ = self.vault.remove(&self.reference(id));
        let _ = std::fs::remove_file(self.legacy_file(id));
    }

    /// Keeps a secret main decrypted from Electron's file (unless the vault already has one) and deletes that file.
    fn adopt(&self, id: &str, secret: Option<&str>) -> Result<bool, Fault> {
        let adopted = match secret.filter(|secret| !secret.is_empty()) {
            Some(secret) if !self.has(id) => {
                self.vault
                    .store(&self.reference(id), secret)
                    .map_err(|e| Fault::new("secret_store", e))?;
                true
            }
            _ => false,
        };
        match std::fs::remove_file(self.legacy_file(id)) {
            Ok(()) => Ok(adopted),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(adopted),
            Err(e) => Err(Fault::new(
                "secret_store",
                format!("The old secret file could not be removed: {e}"),
            )),
        }
    }
}

/// The three stores, as `routines.adoptLegacySecrets` names them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Store {
    Mail,
    Trackers,
    Connectors,
}

impl Store {
    fn prefix(self) -> &'static str {
        match self {
            Store::Mail => "mail",
            Store::Trackers => "tracker",
            Store::Connectors => "connector",
        }
    }

    fn legacy_dir(self) -> &'static str {
        match self {
            Store::Mail => "mail-accounts",
            Store::Trackers => "trackers",
            Store::Connectors => "bot-connectors",
        }
    }
}

/// The JSON file `name` in `<userData>`, or Null when it is missing or unreadable.
fn read_json(user_data: &Path, name: &str) -> Value {
    std::fs::read_to_string(user_data.join(name))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or(Value::Null)
}

fn write_json(user_data: &Path, name: &str, value: &Value) -> Result<(), Fault> {
    let text =
        serde_json::to_string_pretty(value).map_err(|e| Fault::new("internal", e.to_string()))?;
    momo_base::disk::tree::write_atomic_if(
        &user_data.join(name),
        text.as_bytes(),
        Some(0o600),
        0o700,
        &|| true,
    )?;
    Ok(())
}

/// The app's `proxyUrl` preference, which carries every request to a service that is not on this computer.
fn proxy_pref(user_data: &Path) -> Value {
    let file = user_data.join("prefs.json");
    crate::prefs::get(&file.to_string_lossy(), "proxyUrl")
        .ok()
        .flatten()
        .unwrap_or(Value::Null)
}

/// `randomUUID()`'s shape.
fn random_hex(bytes: usize) -> String {
    let mut buffer = vec![0; bytes];
    if crate::sys::random(&mut buffer).is_err() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_nanos())
            .to_le_bytes();
        for (index, byte) in buffer.iter_mut().enumerate() {
            *byte = nanos[index % nanos.len()];
        }
    }
    buffer.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn uuid() -> String {
    let hex = random_hex(16);
    let mut chars: Vec<char> = hex.chars().collect();
    chars[12] = '4';
    chars[16] = ['8', '9', 'a', 'b'][chars[16].to_digit(16).unwrap_or(0) as usize & 3];
    let hex: String = chars.into_iter().collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    )
}

/// A routine's ask for an account's credential (`schedules.routineAsk`'s `email`, `slack`, `linear`, `google`),
/// answered from the vault; None for a kind main answers (or before the shell named `<userData>`).
pub async fn routine_value(kind: &str, account: Option<&str>) -> Option<Result<Value, Fault>> {
    routine_value_in(&user_data()?, kind, account.unwrap_or_default()).await
}

async fn routine_value_in(
    user_data: &Path,
    kind: &str,
    account: &str,
) -> Option<Result<Value, Fault>> {
    Some(match kind {
        "telegram" | "discord" => bot_connectors::messenger_token(user_data, kind, account),
        "email" => mail::poll_account(user_data, account).await,
        "slack" => bot_connectors::slack_tokens(user_data, account)
            .map(|tokens| json!({ "appToken": tokens.and_then(|tokens| tokens.app_token) })),
        "linear" => trackers::linear_account(user_data, account),
        "google" => bot_connectors::google_sign(user_data, account),
        _ => return None,
    })
}

/// What one reply through a bot's connector posts with (`slack`: the app's bot token; `linear`: the tracker account
/// with its header); None for a service main answers (`github`'s runner) or before the shell named `<userData>`.
pub fn connector_credential(service: &str, account: &str) -> Option<Result<Value, Fault>> {
    connector_credential_in(&user_data()?, service, account)
}

fn connector_credential_in(
    user_data: &Path,
    service: &str,
    account: &str,
) -> Option<Result<Value, Fault>> {
    Some(match service {
        "telegram" | "discord" => bot_connectors::messenger_token(user_data, service, account),
        "slack" => match bot_connectors::slack_tokens(user_data, account) {
            Ok(Some(tokens)) => Ok(json!({ "botToken": tokens.bot_token })),
            Ok(None) => Err(Fault::new(
                "connector_credential",
                "That Slack app is no longer kept: set it up again on the bot's page",
            )),
            Err(fault) => Err(fault),
        },
        "linear" => trackers::linear_account(user_data, account),
        _ => return None,
    })
}

/// A kept Slack app's tokens (`schedules.webhook`'s signing secret, a thread chat's bot token); None when it is not
/// kept or cannot be read here.
pub fn slack_tokens(account: &str) -> Option<bot_connectors::SlackTokens> {
    bot_connectors::slack_tokens(&user_data()?, account)
        .ok()
        .flatten()
}

#[derive(Deserialize)]
pub(crate) struct Legacy {
    id: String,
    secret: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AdoptParams {
    user_data: PathBuf,
    store: Store,
    secrets: Vec<Legacy>,
}

pub(crate) fn adopt(user_data: &Path, store: Store, secrets: &[Legacy]) -> Result<usize, Fault> {
    let _guard = lock();
    let kept = Secrets::new(user_data, store);
    let mut adopted = 0;
    for legacy in secrets {
        if kept.adopt(&legacy.id, legacy.secret.as_deref())? {
            adopted += 1;
        }
    }
    Ok(adopted)
}

pub fn register(registry: &mut Registry) {
    momo_base::handle!(registry, "routines.adoptLegacySecrets", |call| async move {
        let params: AdoptParams = call.params()?;
        let adopted = momo_base::server::on_pool(
            move || adopt(&params.user_data, params.store, &params.secrets),
            "routine secrets panicked",
        )
        .await??;
        Reply::json(&json!({ "adopted": adopted }))
    });
}
