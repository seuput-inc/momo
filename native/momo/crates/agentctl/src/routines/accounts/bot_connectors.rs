//! What a bot's connectors need that is not a routine (contract `src/shared/bot-connectors.ts`): the Slack apps and the
//! Google sign-ins the owner made for bots, in `<userData>/bot-connectors.json` (no secret in it), each token in the
//! vault (`connector-<id>-<kind>`). The owner picks a credential file in this computer's native dialog (main shows it,
//! `pickConnectorFile` over `routines.ipcPort`) and the core reads it; no page supplies a path or receives a secret.
//!
//! `bot-connectors:command`: `list`, `importSlack {mode, id?}`, `importLinear`, `removeSlack {id}`,
//! `signInGoogle {id?}`, `cancelGoogle`, `removeGoogle {id}`. Anything but `list` only from this computer's own window.

use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::{LazyLock, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{GMAIL, Secrets, Store, Unread, lock, read_json};
use crate::relock::Relock;
use crate::routines::{connectors, google};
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

#[derive(Default)]
struct File {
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

fn id_ok(id: &str, prefix: &str) -> bool {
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
        &json!({ "version": 1, "slack": file.slack, "google": file.google }),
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
    json!({ "slack": slack, "google": google })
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
            let again = if service == "Slack" {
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

async fn sign_in_google(
    user_data: &Path,
    client: Option<(String, String)>,
    id: Option<&str>,
    open: impl FnOnce(String) -> Opened,
) -> Result<Value, Fault> {
    let choose = || {
        Fault::new(
            "invalid_params",
            "Choose the Google app's client file (client_secret_….json)",
        )
    };
    let (client_id, client_secret) = match client {
        Some(client) => client,
        None => {
            let file = load(user_data);
            let kept = file
                .google
                .iter()
                .find(|account| Some(account.id.as_str()) == id)
                .ok_or_else(choose)?;
            let secret = read(&secrets(user_data), &kept.id, "client", "Google")?
                .filter(|secret| !secret.is_empty())
                .ok_or_else(choose)?;
            (kept.client_id.clone(), secret)
        }
    };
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
    let (flow, url) = match google::sign_in(&client_id, &client_secret).await {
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
        let email = signed["email"]
            .as_str()
            .unwrap_or_default()
            .trim()
            .to_lowercase();
        let refresh = signed["refreshToken"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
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
        kept.save(&key(&id, "client"), &client_secret)?;
        kept.save(&key(&id, "refresh"), &refresh)?;
        file.google.retain(|account| account.id != id);
        file.google.push(GoogleAccount {
            id: id.clone(),
            email,
            client_id: client_id.clone(),
        });
        write(user_data, &file)?;
        Ok::<_, Fault>(id)
    }
    .await;
    // The browser never opened, or the wait gave up: the listener goes too.
    google::sign_in_cancel(&flow);
    *SIGNING_IN.relock() = None;
    Ok(with_imported(user_data, &outcome?))
}

/// One import action: a picked file, or (for a kept Google account) its kept client.
async fn import(
    user_data: &Path,
    action: &str,
    request: &Value,
    pick: impl FnOnce() -> Picked,
    open: impl FnOnce(String) -> Opened,
) -> Result<Value, Fault> {
    let id = request["id"].as_str();
    if action == "signInGoogle" && id.is_some() {
        return sign_in_google(user_data, None, id, open).await;
    }
    let Some(path) = pick().await? else {
        return Ok(state(user_data));
    };
    let text = read_picked(&path)?;
    match action {
        "signInGoogle" => {
            sign_in_google(user_data, Some(google_client_file(&text)?), None, open).await
        }
        "importLinear" => {
            let id = super::trackers::connect_linear(user_data, &text).await?;
            Ok(with_imported(user_data, &id))
        }
        _ => {
            let credentials: SlackFile = serde_json::from_str(&text)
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
        "removeSlack" => only(&["id"]) && id_ok_for("slack-", true),
        "signInGoogle" => only(&["id"]) && id_ok_for("google-", false),
        "removeGoogle" => only(&["id"]) && id_ok_for("google-", true),
        _ => false,
    };
    valid.then_some(action)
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
        "importSlack" | "importLinear" | "signInGoogle" => {
            import(user_data, action, request, pick, open)
                .await
                // Neither a parser's input excerpt, a local path nor a provider's error body leaves this operation.
                .map_err(|_| Fault::new("connector_import", IMPORT_FAILED))
        }
        "cancelGoogle" => {
            let flow = SIGNING_IN.relock().clone();
            if let Some(flow) = flow.filter(|flow| !flow.is_empty()) {
                google::sign_in_cancel(&flow);
            }
            Ok(state(user_data))
        }
        "removeSlack" | "removeGoogle" => {
            let id = request["id"].as_str().unwrap_or_default();
            let _guard = lock();
            let mut file = load(user_data);
            let kinds: &[&str] = if action == "removeSlack" {
                file.slack.retain(|app| app.id != id);
                &SLACK_SECRETS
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
