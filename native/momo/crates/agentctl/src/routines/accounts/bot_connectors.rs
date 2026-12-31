//! What a bot's connectors need that is not a routine (contract `src/shared/bot-connectors.ts`): messaging bots, Slack apps and
//! Google sign-ins the owner made for bots, in `<userData>/bot-connectors.json` (no secret in it), each token in the
//! vault (`connector-<id>-<kind>`). The owner picks a credential file in this computer's native dialog
//! (`botConnectors.pickFile` on the shell port) and the core reads it; no page supplies a path or receives a secret.
//! For a paired computer's bot the owner picks it here and that computer keeps it (`for_paired`, `accept`).
//!
//! `bot-connectors:command`: `list`, `importSlack {mode, id?}`, `importLinear`, `removeSlack {id}`,
//! `importMessenger {service}`, `removeMessenger {id}`,
//! `signInGoogle {id?}`, `cancelGoogle`, `removeGoogle {id}`. Anything but `list` only from this computer's own window.

use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::{LazyLock, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{GMAIL, Secrets, Store, Unread, lock, read_json};
use crate::relock::Relock;
use crate::routines::{connectors, google, messenger};
use crate::server::{Fault, Scope};

const FILE: &str = "bot-connectors.json";
const SLACK_SECRETS: [&str; 3] = ["bot", "app", "signing"];
const GOOGLE_SECRETS: [&str; 2] = ["client", "refresh"];
/// The most a credential file holds.
const FILE_MAX: u64 = 20_000;
const IMPORT_FAILED: &str =
    "Could not connect the account. Check the credential file and sign-in, then try again.";
const NOT_HERE: &str = "Manage connector credentials on the computer the bot runs on";

/// A picked file's path, or None when the person cancelled.
pub type Picked = Pin<Box<dyn Future<Output = Result<Option<String>, Fault>> + Send>>;
/// Opening Google's sign-in page in the person's browser.
pub type Opened = Pin<Box<dyn Future<Output = Result<(), Fault>> + Send>>;

/// The Google sign-in under way (its flow id); one at a time.
static SIGNING_IN: LazyLock<Mutex<Option<String>>> = LazyLock::new(Mutex::default);

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SlackApp {
    id: String,
    team: String,
    team_id: String,
    bot_user_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GoogleAccount {
    id: String,
    email: String,
    client_id: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Messenger {
    service: String,
    id: String,
    bot_user_id: String,
}

#[derive(Default)]
struct File {
    messengers: Vec<Messenger>,
    slack: Vec<SlackApp>,
    google: Vec<GoogleAccount>,
}

/// A kept Slack app's tokens: main → never; the core's requests only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlackTokens {
    pub bot_token: String,
    pub app_token: Option<String>,
    pub signing_secret: Option<String>,
}

pub(crate) fn id_ok(id: &str, prefix: &str) -> bool {
    id.strip_prefix(prefix).is_some_and(|rest| {
        rest.len() == 16
            && rest
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

fn load(user_data: &Path) -> File {
    let parsed = read_json(user_data, FILE);
    let list = |key: &str| {
        parsed
            .get(key)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    };
    File {
        messengers: list("messengers")
            .into_iter()
            .filter_map(|item| serde_json::from_value::<Messenger>(item).ok())
            .filter(|m| {
                messenger::valid_account(&m.service, &m.id) && messenger::valid_id(&m.bot_user_id)
            })
            .collect(),
        slack: list("slack")
            .into_iter()
            .filter_map(|item| serde_json::from_value::<SlackApp>(item).ok())
            .filter(|app| id_ok(&app.id, "slack-"))
            .collect(),
        google: list("google")
            .into_iter()
            .filter_map(|item| serde_json::from_value::<GoogleAccount>(item).ok())
            .filter(|account| id_ok(&account.id, "google-"))
            .collect(),
    }
}

fn write(user_data: &Path, file: &File) -> Result<(), Fault> {
    super::write_json(
        user_data,
        FILE,
        &json!({ "version": 1, "slack": file.slack, "google": file.google, "messengers":file.messengers }),
    )
}

fn secrets(user_data: &Path) -> Secrets {
    Secrets::new(user_data, Store::Connectors)
}

fn key(id: &str, kind: &str) -> String {
    format!("{id}-{kind}")
}

/// `BotConnectorsState`.
pub fn state(user_data: &Path) -> Value {
    let file = load(user_data);
    let kept = secrets(user_data);
    let slack: Vec<Value> = file
        .slack
        .iter()
        .map(|app| {
            let reentry = SLACK_SECRETS
                .iter()
                .any(|kind| kept.needs_reentry(&key(&app.id, kind)));
            json!({
                "id": app.id,
                "team": app.team,
                "teamId": app.team_id,
                "botUserId": app.bot_user_id,
                "socketMode": !reentry && kept.has(&key(&app.id, "app")),
                "signingSecret": !reentry && kept.has(&key(&app.id, "signing")),
                "needsReentry": reentry,
            })
        })
        .collect();
    let google: Vec<Value> = file
        .google
        .iter()
        .map(|account| {
            json!({
                "id": account.id,
                "email": account.email,
                "needsReentry": GOOGLE_SECRETS.iter().any(|kind| kept.needs_reentry(&key(&account.id, kind))),
            })
        })
        .collect();
    let mut state = json!({ "slack": slack, "google": google });
    if !file.messengers.is_empty() {
        state["messengers"] = Value::Array(
            file.messengers
                .iter()
                .map(|app| {
                    let mut shown = json!(app);
                    let key = key(&app.id, "bot");
                    shown["needsReentry"] = (kept.needs_reentry(&key) || !kept.has(&key)).into();
                    shown
                })
                .collect(),
        );
    }
    state
}

fn with_imported(user_data: &Path, id: &str) -> Value {
    let mut answer = state(user_data);
    answer["importedId"] = id.into();
    answer
}

/// One kept token; None when none is kept.
fn read(kept: &Secrets, id: &str, kind: &str, service: &str) -> Result<Option<String>, Fault> {
    match kept.read(&key(id, kind)) {
        Ok(secret) => Ok(Some(secret)),
        Err(Unread::Missing) => Ok(None),
        Err(reason) => {
            let again = if service != "Google" {
                "enter them again on the bot's page"
            } else {
                "sign in again on the bot's page"
            };
            Err(Fault::new(
                "connector_credential",
                if reason == Unread::Reentry {
                    format!(
                        "the {service} tokens cannot be read without macOS asking for your login password; {again}"
                    )
                } else {
                    format!("the {service} tokens could not be read on this computer; {again}")
                },
            ))
        }
    }
}

/// A kept app's tokens for one Socket Mode connection, one reply or one signed call; None when it is not kept.
pub(super) fn slack_tokens(user_data: &Path, id: &str) -> Result<Option<SlackTokens>, Fault> {
    if !load(user_data).slack.iter().any(|app| app.id == id) {
        return Ok(None);
    }
    let kept = secrets(user_data);
    let Some(bot_token) = read(&kept, id, "bot", "Slack")? else {
        return Ok(None);
    };
    Ok(Some(SlackTokens {
        bot_token,
        app_token: read(&kept, id, "app", "Slack")?,
        signing_secret: read(&kept, id, "signing", "Slack")?,
    }))
}

pub(super) fn messenger_token(user_data: &Path, service: &str, id: &str) -> Result<Value, Fault> {
    if load(user_data)
        .messengers
        .iter()
        .any(|app| app.service == service && app.id == id)
        && let Some(token) = read(&secrets(user_data), id, "bot", service)?
        && messenger::valid_token(service, &token)
    {
        return Ok(json!({"botToken":token}));
    }
    Err(Fault::new(
        "connector_credential",
        "Set up the messaging bot again on the bot's page",
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct MessengerFile {
    bot_token: String,
}

fn save_messenger(
    user_data: &Path,
    service: &str,
    bot_user_id: String,
    token: &str,
) -> Result<Value, Fault> {
    let _guard = lock();
    let mut file = load(user_data);
    let kept = secrets(user_data);
    if let Some(app) = file
        .messengers
        .iter()
        .find(|app| app.service == service && app.bot_user_id == bot_user_id)
    {
        kept.save(&key(&app.id, "bot"), token)?;
        return Ok(with_imported(user_data, &app.id));
    }
    let id = format!("{service}-{}", super::random_hex(8));
    file.messengers.push(Messenger {
        service: service.into(),
        id: id.clone(),
        bot_user_id,
    });
    let reference = key(&id, "bot");
    kept.save(&reference, token)?;
    if let Err(error) = write(user_data, &file) {
        kept.remove(&reference);
        return Err(error);
    }
    Ok(with_imported(user_data, &id))
}

/// A Google sign-in's client and refresh token by its e-mail or id, for one access token.
pub(super) fn google_sign(user_data: &Path, account: &str) -> Result<Value, Fault> {
    let wanted = account.trim().to_lowercase();
    let file = load(user_data);
    let kept = file
        .google
        .iter()
        .find(|item| item.email == wanted || item.id == account)
        .ok_or_else(|| {
            Fault::new(
                "connector_credential",
                format!(
                    "no Google account {account} is signed in for bots; sign in on the bot's page"
                ),
            )
        })?;
    let vault = secrets(user_data);
    let client = read(&vault, &kept.id, "client", "Google")?;
    let refresh = read(&vault, &kept.id, "refresh", "Google")?;
    match (client, refresh) {
        (Some(client_secret), Some(refresh_token)) => Ok(json!({
            "clientId": kept.client_id,
            "clientSecret": client_secret,
            "refreshToken": refresh_token,
        })),
        _ => Err(Fault::new(
            "connector_credential",
            format!("sign in to Google ({}) again on the bot's page", kept.email),
        )),
    }
}

/// An email routine's mailbox when its account is a Google sign-in (`google:<email>`): Gmail's IMAP with a fresh
/// access token (XOAUTH2, `routines/imap`).
pub(super) async fn gmail_mailbox(user_data: &Path, name: &str) -> Result<Value, Fault> {
    let email = name[GMAIL.len()..].trim().to_lowercase();
    let sign = google_sign(user_data, &email)?;
    let text = |key: &str| sign[key].as_str().unwrap_or_default().to_owned();
    let (access, _) = google::access_token(
        &text("clientId"),
        &text("clientSecret"),
        &text("refreshToken"),
    )
    .await
    .map_err(|error| Fault::new("google_token", error))?;
    Ok(json!({
        "id": format!("{GMAIL}{email}"),
        "label": format!("Gmail ({email})"),
        "address": email,
        "connection": {
            "host": "imap.gmail.com",
            "port": 993,
            "plainLoopback": false,
            "login": { "username": email, "password": access, "mailbox": "INBOX", "oauth": true },
            "timeoutMs": 30_000,
        },
    }))
}

/// A Slack token's shape: what Slack's own settings page shows, nothing a line break or a space could ride in.
fn token_ok(text: &str) -> bool {
    (10..=300).contains(&text.len()) && text.bytes().all(|b| (0x21..=0x7e).contains(&b))
}

/// The client of the JSON file Google Cloud downloads for a Desktop OAuth client (Orca
/// `main/google/google-client-file.ts:1-86`): `installed.client_id` and `installed.client_secret`. A Web application
/// client cannot sign in through this computer's loopback.
fn google_client_file(text: &str) -> Result<(String, String), Fault> {
    let refused = || {
        Fault::new(
            "invalid_params",
            "That is not the client file Google Cloud downloads (client_secret_….json)",
        )
    };
    let parsed: Value = serde_json::from_str(text).map_err(|_| refused())?;
    if parsed.get("web").is_some() && parsed.get("installed").is_none() {
        return Err(Fault::new(
            "invalid_params",
            "That is a Web application client; make a Desktop app client in Google Cloud instead",
        ));
    }
    let installed = &parsed["installed"];
    let field = |key: &str| {
        installed[key]
            .as_str()
            .unwrap_or_default()
            .trim()
            .to_owned()
    };
    let (client_id, client_secret) = (field("client_id"), field("client_secret"));
    if !client_id.ends_with(".apps.googleusercontent.com") || !token_ok(&client_secret) {
        return Err(refused());
    }
    Ok((client_id, client_secret))
}

/// Reads a picked credential file: a regular file of at most 20 kB.
fn read_picked(path: &str) -> Result<String, Fault> {
    let refused = || Fault::new("invalid_params", IMPORT_FAILED);
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.custom_flags(libc_nonblock());
    }
    let file = options.open(path).map_err(|_| refused())?;
    let meta = file.metadata().map_err(|_| refused())?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > FILE_MAX {
        return Err(refused());
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    std::io::Read::read_to_end(&mut std::io::Read::take(file, FILE_MAX + 1), &mut bytes)
        .map_err(|_| refused())?;
    if bytes.len() as u64 != meta.len() {
        return Err(refused());
    }
    Ok(String::from_utf8_lossy(&bytes).trim().to_owned())
}

/// `O_NONBLOCK`: a FIFO picked in the dialog never hangs the read.
#[cfg(unix)]
fn libc_nonblock() -> i32 {
    #[cfg(target_os = "linux")]
    {
        0o4000
    }
    #[cfg(not(target_os = "linux"))]
    {
        0x0004
    }
}

/// `connectors::slack_api`'s `auth.test`: whose workspace and bot user the bot token is.
async fn slack_check(bot: &str) -> Result<(String, String, String), Fault> {
    let said = connectors::slack_api(bot, "auth.test", &json!({}))
        .await
        .map_err(|error| Fault::new("slack_refused", error))?;
    let text = |key: &str| said[key].as_str().unwrap_or_default().to_owned();
    Ok((text("team_id"), text("team"), text("user_id")))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct SlackFile {
    #[serde(default)]
    bot_token: Option<String>,
    #[serde(default)]
    app_token: Option<String>,
    #[serde(default)]
    signing_secret: Option<String>,
}

fn checked_token(value: Option<&str>, prefix: &str, what: &str) -> Result<Option<String>, Fault> {
    let Some(value) = value else {
        return Ok(None);
    };
    let text = value.trim();
    if !token_ok(text) || !text.starts_with(prefix) {
        return Err(Fault::new("invalid_params", format!("Invalid {what}")));
    }
    Ok(Some(text.to_owned()))
}

async fn save_slack(
    user_data: &Path,
    credentials: SlackFile,
    id: Option<&str>,
) -> Result<Value, Fault> {
    let file = load(user_data);
    let existing = match id {
        Some(id) => Some(
            file.slack
                .iter()
                .find(|app| app.id == id)
                .cloned()
                .ok_or_else(|| Fault::new("invalid_params", "That Slack app is no longer kept"))?,
        ),
        None => None,
    };
    let bot = checked_token(
        credentials.bot_token.as_deref(),
        "xoxb-",
        "bot token (xoxb-…)",
    )?;
    let app = checked_token(
        credentials.app_token.as_deref(),
        "xapp-",
        "app-level token (xapp-…)",
    )?;
    let signing = checked_token(credentials.signing_secret.as_deref(), "", "signing secret")?;
    let enter = || Fault::new("invalid_params", "Enter the bot token (xoxb-…)");
    let mut stored = existing.clone();
    if let Some(bot) = &bot {
        // Slack says whose workspace and bot user the token is before anything is kept.
        let (team_id, team, user_id) = slack_check(bot).await?;
        if let Some(existing) = &existing
            && (existing.team_id != team_id || existing.bot_user_id != user_id)
        {
            return Err(Fault::new(
                "invalid_params",
                "Choose the credential file for this Slack app",
            ));
        }
        let same = file
            .slack
            .iter()
            .find(|kept| kept.team_id == team_id && kept.bot_user_id == user_id);
        let id = existing.as_ref().or(same).map_or_else(
            || format!("slack-{}", super::random_hex(8)),
            |app| app.id.clone(),
        );
        stored = Some(SlackApp {
            id,
            team,
            team_id,
            bot_user_id: user_id,
        });
    }
    let stored = stored.ok_or_else(enter)?;
    let _guard = lock();
    let kept = secrets(user_data);
    if let Some(bot) = &bot {
        kept.save(&key(&stored.id, "bot"), bot)?;
    }
    for (kind, value) in [("app", &app), ("signing", &signing)] {
        if let Some(value) = value {
            kept.save(&key(&stored.id, kind), value)?;
        }
    }
    let mut file = load(user_data);
    file.slack.retain(|app| app.id != stored.id);
    let id = stored.id.clone();
    file.slack.push(stored);
    write(user_data, &file)?;
    Ok(with_imported(user_data, &id))
}

/// Signs in to Google with a desktop client in this computer's browser: the account's e-mail and refresh token.
async fn google_consent(
    client_id: &str,
    client_secret: &str,
    open: impl FnOnce(String) -> Opened,
) -> Result<(String, String), Fault> {
    {
        let mut signing = SIGNING_IN.relock();
        if signing.is_some() {
            return Err(Fault::new(
                "google_sign_in",
                "A Google sign-in is already waiting in the browser",
            ));
        }
        // Taken now, so a second sign-in asked meanwhile is refused; the flow's id follows.
        *signing = Some(String::new());
    }
    let (flow, url) = match google::sign_in(client_id, client_secret).await {
        Ok(started) => started,
        Err(fault) => {
            *SIGNING_IN.relock() = None;
            return Err(fault);
        }
    };
    *SIGNING_IN.relock() = Some(flow.clone());
    let outcome = async {
        open(url).await?;
        let signed = google::sign_in_wait(&flow, &Scope::detached()).await?;
        let text = |key: &str| signed[key].as_str().unwrap_or_default().to_owned();
        Ok::<_, Fault>((text("email").trim().to_lowercase(), text("refreshToken")))
    }
    .await;
    // The browser never opened, or the wait gave up: the listener goes too.
    google::sign_in_cancel(&flow);
    *SIGNING_IN.relock() = None;
    outcome
}

/// Keeps a signed-in Google account here, in place of the one with its e-mail.
fn save_google(
    user_data: &Path,
    (client_id, client_secret): (&str, &str),
    (email, refresh): (&str, &str),
) -> Result<Value, Fault> {
    let _guard = lock();
    let mut file = load(user_data);
    let id = file
        .google
        .iter()
        .find(|account| account.email == email)
        .map_or_else(
            || format!("google-{}", super::random_hex(8)),
            |account| account.id.clone(),
        );
    let kept = secrets(user_data);
    kept.save(&key(&id, "client"), client_secret)?;
    kept.save(&key(&id, "refresh"), refresh)?;
    file.google.retain(|account| account.id != id);
    file.google.push(GoogleAccount {
        id: id.clone(),
        email: email.to_owned(),
        client_id: client_id.to_owned(),
    });
    write(user_data, &file)?;
    Ok(with_imported(user_data, &id))
}

/// A kept Google account's client, for signing in to it again.
fn kept_client(user_data: &Path, id: &str) -> Result<(String, String), Fault> {
    let choose = || {
        Fault::new(
            "invalid_params",
            "Choose the Google app's client file (client_secret_….json)",
        )
    };
    let file = load(user_data);
    let kept = file
        .google
        .iter()
        .find(|account| account.id == id)
        .ok_or_else(choose)?;
    let secret = read(&secrets(user_data), &kept.id, "client", "Google")?
        .filter(|secret| !secret.is_empty())
        .ok_or_else(choose)?;
    Ok((kept.client_id.clone(), secret))
}

/// One import action: a picked file, or (for a kept Google account) its kept client.
async fn import(
    user_data: &Path,
    action: &str,
    request: &Value,
    pick: impl FnOnce() -> Picked,
    open: impl FnOnce(String) -> Opened,
) -> Result<Value, Fault> {
    let kept = request["id"].as_str().filter(|_| action == "signInGoogle");
    let text = match kept {
        Some(_) => String::new(),
        None => match pick().await? {
            Some(path) => read_picked(&path)?,
            None => return Ok(state(user_data)),
        },
    };
    if action != "signInGoogle" {
        return import_text(user_data, action, request, &text).await;
    }
    let (client_id, client_secret) = match kept {
        Some(id) => kept_client(user_data, id)?,
        None => google_client_file(&text)?,
    };
    let (email, refresh) = google_consent(&client_id, &client_secret, open).await?;
    save_google(user_data, (&client_id, &client_secret), (&email, &refresh))
}

/// A messenger, Slack or Linear credential file's text, checked with its service and kept here.
async fn import_text(
    user_data: &Path,
    action: &str,
    request: &Value,
    text: &str,
) -> Result<Value, Fault> {
    let id = request["id"].as_str();
    match action {
        "importMessenger" => {
            let credential: MessengerFile = serde_json::from_str(text)
                .map_err(|_| Fault::new("invalid_params", IMPORT_FAILED))?;
            let service = request["service"].as_str().unwrap_or_default();
            let token = credential.bot_token.trim();
            let id = messenger::identity(service, token)
                .await
                .map_err(|e| Fault::new("connector_import", e))?;
            save_messenger(user_data, service, id, token)
        }
        "importLinear" => {
            let id = super::trackers::connect_linear(user_data, text).await?;
            Ok(with_imported(user_data, &id))
        }
        _ => {
            let credentials: SlackFile = serde_json::from_str(text)
                .map_err(|_| Fault::new("invalid_params", IMPORT_FAILED))?;
            let too_long = [
                &credentials.bot_token,
                &credentials.app_token,
                &credentials.signing_secret,
            ]
            .into_iter()
            .flatten()
            .any(|value| value.encode_utf16().count() > 400);
            let empty = [&credentials.app_token, &credentials.signing_secret]
                .into_iter()
                .flatten()
                .any(String::is_empty);
            if too_long || empty {
                return Err(Fault::new("invalid_params", IMPORT_FAILED));
            }
            let socket = request["mode"] == "socket";
            let given = if socket {
                credentials.app_token.is_some()
            } else {
                credentials.signing_secret.is_some()
            };
            let kept = match id {
                Some(id) if !given => slack_tokens(user_data, id)?.is_some_and(|tokens| {
                    if socket {
                        tokens.app_token.is_some()
                    } else {
                        tokens.signing_secret.is_some()
                    }
                }),
                _ => false,
            };
            if !given && !kept {
                return Err(Fault::new("invalid_params", IMPORT_FAILED));
            }
            save_slack(user_data, credentials, id).await
        }
    }
}

/// The request's shape (`parseBotConnectorsRequest`, strict): its action, when every key it holds belongs to it.
fn action_of(request: &Value) -> Option<&str> {
    let object = request.as_object()?;
    let action = object.get("action")?.as_str()?;
    let id_ok_for = |prefix: &str, required: bool| match object.get("id") {
        None => !required,
        Some(id) => id.as_str().is_some_and(|id| id_ok(id, prefix)),
    };
    let only = |keys: &[&str]| {
        object
            .keys()
            .all(|key| key == "action" || keys.contains(&key.as_str()))
    };
    let valid = match action {
        "list" | "importLinear" | "cancelGoogle" => only(&[]),
        "importSlack" => {
            only(&["mode", "id"])
                && matches!(
                    object.get("mode").and_then(Value::as_str),
                    Some("socket" | "url")
                )
                && id_ok_for("slack-", false)
        }
        "importMessenger" => {
            only(&["service"])
                && matches!(request["service"].as_str(), Some("telegram" | "discord"))
        }
        "removeMessenger" => {
            only(&["id"]) && (id_ok_for("telegram-", true) || id_ok_for("discord-", true))
        }
        "removeSlack" => only(&["id"]) && id_ok_for("slack-", true),
        "signInGoogle" => only(&["id"]) && id_ok_for("google-", false),
        "removeGoogle" => only(&["id"]) && id_ok_for("google-", true),
        _ => false,
    };
    valid.then_some(action)
}

fn import_failed(_: Fault) -> Fault {
    // Neither a parser's input excerpt, a local path nor a provider's error body leaves this operation.
    Fault::new("connector_import", IMPORT_FAILED)
}

/// An import for a bot of a paired computer: the file is picked and read here, and Google is signed in to in this
/// computer's browser. What that computer keeps (`accept`'s params), None when the person cancelled. Nothing stays here.
pub async fn for_paired(
    request: &Value,
    native: bool,
    pick: impl FnOnce() -> Picked,
    open: impl FnOnce(String) -> Opened,
) -> Result<Option<Value>, Fault> {
    let action = action_of(request)
        .filter(|action| {
            matches!(
                *action,
                "importSlack" | "importLinear" | "importMessenger" | "signInGoogle"
            )
        })
        .ok_or_else(|| Fault::new("invalid_params", "Invalid bot connectors request"))?;
    if !native {
        return Err(Fault::new("invalid_params", NOT_HERE));
    }
    let gathered = async {
        let Some(path) = pick().await? else {
            return Ok(None);
        };
        let text = read_picked(&path)?;
        if action != "signInGoogle" {
            return Ok(Some(json!({ "request": request, "text": text })));
        }
        let (client_id, client_secret) = google_client_file(&text)?;
        let (email, refresh) = google_consent(&client_id, &client_secret, open).await?;
        Ok(Some(json!({
            "request": { "action": "signInGoogle" },
            "google": { "clientId": client_id, "clientSecret": client_secret, "email": email, "refreshToken": refresh },
        })))
    };
    gathered.await.map_err(import_failed)
}

/// `host.botConnectors.import`: a credential the owner chose on a paired computer (`for_paired`), checked as this
/// computer's own import and kept in its vault. The answer names the account, never a secret.
pub async fn accept(user_data: &Path, params: &Value) -> Result<Value, Fault> {
    accept_from(user_data, params, google::GOOGLE).await
}

pub(super) async fn accept_from(
    user_data: &Path,
    params: &Value,
    at: google::Endpoints<'_>,
) -> Result<Value, Fault> {
    let invalid = || Fault::new("invalid_params", "Invalid bot connectors request");
    let request = &params["request"];
    let action = action_of(request).ok_or_else(invalid)?;
    match action {
        "importSlack" | "importLinear" | "importMessenger" => {
            let text = params["text"]
                .as_str()
                .filter(|text| !text.is_empty() && text.len() as u64 <= FILE_MAX)
                .ok_or_else(invalid)?;
            import_text(user_data, action, request, text)
                .await
                .map_err(import_failed)
        }
        "signInGoogle" if request.get("id").is_none() => {
            let text = |key: &str| params["google"][key].as_str().unwrap_or_default();
            let (client, secret) = (text("clientId"), text("clientSecret"));
            let (email, refresh) = (text("email"), text("refreshToken"));
            if !client.ends_with(".apps.googleusercontent.com")
                || !token_ok(client)
                || !token_ok(secret)
                || !email.contains('@')
                || email.len() > 320
                || email != email.trim().to_lowercase()
                || refresh.is_empty()
                || refresh.len() as u64 > FILE_MAX
            {
                return Err(invalid());
            }
            // Google says whose token it is before one kept here is replaced: the sender's word is not enough.
            let account = google::account_of(at, client, secret, refresh)
                .await
                .map_err(|error| import_failed(Fault::new("google_token", error)))?;
            if account != email {
                return Err(import_failed(Fault::new("google_token", "another account")));
            }
            save_google(user_data, (client, secret), (email, refresh)).map_err(import_failed)
        }
        _ => Err(invalid()),
    }
}

/// `bot-connectors:command`'s request. `native`: the caller is this computer's own window (no peer, no agent), the
/// only one that may change a credential or open the picker.
pub async fn command(
    user_data: &Path,
    request: &Value,
    native: bool,
    pick: impl FnOnce() -> Picked,
    open: impl FnOnce(String) -> Opened,
) -> Result<Value, Fault> {
    let action = action_of(request)
        .ok_or_else(|| Fault::new("invalid_params", "Invalid bot connectors request"))?;
    if action != "list" && !native {
        return Err(Fault::new("invalid_params", NOT_HERE));
    }
    match action {
        "list" => Ok(state(user_data)),
        "importSlack" | "importLinear" | "importMessenger" | "signInGoogle" => {
            import(user_data, action, request, pick, open)
                .await
                .map_err(import_failed)
        }
        "cancelGoogle" => {
            let flow = SIGNING_IN.relock().clone();
            if let Some(flow) = flow.filter(|flow| !flow.is_empty()) {
                google::sign_in_cancel(&flow);
            }
            Ok(state(user_data))
        }
        "removeSlack" | "removeGoogle" | "removeMessenger" => {
            let id = request["id"].as_str().unwrap_or_default();
            let _guard = lock();
            let mut file = load(user_data);
            let kinds: &[&str] = if action == "removeSlack" {
                file.slack.retain(|app| app.id != id);
                &SLACK_SECRETS
            } else if action == "removeMessenger" {
                file.messengers.retain(|app| app.id != id);
                &["bot"]
            } else {
                file.google.retain(|account| account.id != id);
                &GOOGLE_SECRETS
            };
            let kept = secrets(user_data);
            for kind in kinds {
                kept.remove(&key(id, kind));
            }
            write(user_data, &file)?;
            Ok(state(user_data))
        }
        _ => Err(Fault::new(
            "invalid_params",
            "Invalid bot connectors request",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn messenger_vault_binds_identity_hides_tokens_and_forgets_removed_accounts() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        for (service, other) in [("telegram", "discord"), ("discord", "telegram")] {
            let state = save_messenger(path, service, "42".into(), "synthetic_token").unwrap();
            let id = state["importedId"].as_str().unwrap();
            assert!(messenger::valid_account(service, id));
            assert!(!state.to_string().contains("synthetic_token"));
            assert!(
                !std::fs::read_to_string(path.join(FILE))
                    .unwrap()
                    .contains("synthetic_token")
            );
            assert!(messenger_token(path, service, id).is_err());
            let token = if service == "telegram" {
                "42:synthetic_rotated"
            } else {
                "synthetic.test.rotated"
            };
            let rotated = save_messenger(path, service, "42".into(), token).unwrap();
            assert_eq!(rotated["importedId"], id);
            assert_eq!(rotated["messengers"].as_array().unwrap().len(), 1);
            assert!(messenger_token(path, other, id).is_err());
            assert_eq!(
                super::super::connector_credential_in(path, service, id)
                    .unwrap()
                    .unwrap()["botToken"],
                token
            );
            assert_eq!(
                super::super::routine_value_in(path, service, id)
                    .await
                    .unwrap()
                    .unwrap()["botToken"],
                token
            );
            command(
                path,
                &json!({"action":"removeMessenger","id":id}),
                true,
                || panic!(),
                |_| panic!(),
            )
            .await
            .unwrap();
            assert!(messenger_token(path, service, id).is_err());
            assert!(!secrets(path).has(&key(id, "bot")));
        }
        assert!(
            action_of(
                &json!({"action":"importMessenger","service":"telegram","botToken":"supplied"})
            )
            .is_none()
        );
        assert!(action_of(&json!({"action":"importMessenger","service":"unknown"})).is_none());
    }
}
