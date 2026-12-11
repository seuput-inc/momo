//! The owner's mailboxes for email routines (Settings › Schedules › Email accounts; contract
//! `src/shared/mail-accounts.ts`): the accounts in `<userData>/mail-accounts.json` (no password in it), each password in
//! the vault (`mail-<id>`). A password goes one way: typed in Settings, never read back by a page, an agent or a log;
//! it is read to log in (a routine's poll, the row's Test).
//!
//! `mail-accounts:command`: `list`, `save {id?, draft}`, `remove {id}`, `test {id}`.

use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{GMAIL, Secrets, Store, Unread, bot_connectors, lock, read_json, test_would_ask};
use crate::routines::imap;
use crate::server::{Fault, Scope};

const FILE: &str = "mail-accounts.json";
const DEFAULT_PORT: f64 = 993.0;
const DEFAULT_MAILBOX: &str = "INBOX";
const TIMEOUT_MS: u64 = 30_000;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Stored {
    id: String,
    label: String,
    host: String,
    port: u16,
    username: String,
    mailbox: String,
}

struct Draft {
    label: String,
    host: String,
    /// What the draft said, as JavaScript's `Number(…)` reads it (NaN for anything else).
    port: f64,
    username: String,
    mailbox: String,
    password: Option<String>,
}

fn invalid(message: impl Into<String>) -> Fault {
    Fault::new("invalid_params", message)
}

fn host_ok(host: &str) -> bool {
    !host.is_empty()
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
}

fn line_break(text: &str) -> bool {
    text.contains(['\r', '\n'])
}

/// `mailAccountProblem`: why a draft cannot be saved, as the page's locale key suffix. `editing`: an account that has a
/// password.
fn problem(draft: &Draft, editing: bool) -> Option<&'static str> {
    let length = |text: &str| text.encode_utf16().count();
    if draft.label.trim().is_empty() || length(&draft.label) > 60 {
        return Some("label");
    }
    if !host_ok(draft.host.trim()) || length(&draft.host) > 253 {
        return Some("host");
    }
    if draft.port.fract() != 0.0 || !(1.0..=65_535.0).contains(&draft.port) {
        return Some("port");
    }
    if draft.username.trim().is_empty()
        || length(&draft.username) > 320
        || line_break(&draft.username)
    {
        return Some("username");
    }
    if draft.mailbox.trim().is_empty() || length(&draft.mailbox) > 200 || line_break(&draft.mailbox)
    {
        return Some("mailbox");
    }
    let password = draft.password.as_deref().unwrap_or_default();
    if line_break(password) || length(password) > 1000 {
        return Some("password");
    }
    if !editing && password.is_empty() {
        return Some("password");
    }
    None
}

/// `String(value ?? "")`.
fn text(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// `Number(value ?? 993)`.
fn number(value: &Value) -> f64 {
    match value {
        Value::Null => DEFAULT_PORT,
        Value::Number(number) => number.as_f64().unwrap_or(f64::NAN),
        Value::String(text) if text.trim().is_empty() => 0.0,
        Value::String(text) => text.trim().parse().unwrap_or(f64::NAN),
        Value::Bool(on) => f64::from(u8::from(*on)),
        _ => f64::NAN,
    }
}

fn draft_of(value: &Value) -> Draft {
    let mailbox = text(&value["mailbox"]).trim().to_owned();
    Draft {
        label: text(&value["label"]).trim().to_owned(),
        host: text(&value["host"]).trim().to_owned(),
        port: number(&value["port"]),
        username: text(&value["username"]).trim().to_owned(),
        mailbox: if mailbox.is_empty() {
            DEFAULT_MAILBOX.to_owned()
        } else {
            mailbox
        },
        password: value["password"]
            .as_str()
            .filter(|password| !password.is_empty())
            .map(str::to_owned),
    }
}

fn load(user_data: &Path) -> Vec<Stored> {
    let file = read_json(user_data, FILE);
    let Some(accounts) = file.get("accounts").and_then(Value::as_array) else {
        return Vec::new();
    };
    accounts
        .iter()
        .filter_map(|item| serde_json::from_value::<Stored>(item.clone()).ok())
        .filter(|stored| {
            let draft = Draft {
                label: stored.label.clone(),
                host: stored.host.clone(),
                port: f64::from(stored.port),
                username: stored.username.clone(),
                mailbox: stored.mailbox.clone(),
                password: None,
            };
            problem(&draft, true).is_none()
        })
        .collect()
}

fn write(user_data: &Path, accounts: &[Stored]) -> Result<(), Fault> {
    super::write_json(
        user_data,
        FILE,
        &json!({ "version": 1, "accounts": accounts }),
    )
}

fn secrets(user_data: &Path) -> Secrets {
    Secrets::new(user_data, Store::Mail)
}

/// Whether `id`'s password cannot be read this run: only Electron's file holds it, or the parity launch says the
/// keychain would ask.
fn needs_reentry(secrets: &Secrets, id: &str) -> bool {
    secrets.needs_reentry(id) || (test_would_ask() && secrets.has(id))
}

/// `MailAccountsState`.
pub fn state(user_data: &Path) -> Value {
    let secrets = secrets(user_data);
    let accounts: Vec<Value> = load(user_data)
        .into_iter()
        .map(|account| {
            let reentry = needs_reentry(&secrets, &account.id);
            let has = !reentry && secrets.has(&account.id);
            let address = if account.username.contains('@') {
                account.username.clone()
            } else {
                String::new()
            };
            let mut value = serde_json::to_value(&account).unwrap_or(Value::Null);
            if let Some(object) = value.as_object_mut() {
                object.insert("address".into(), address.into());
                object.insert("hasPassword".into(), has.into());
                object.insert("needsReentry".into(), reentry.into());
            }
            value
        })
        .collect();
    json!({ "accounts": accounts })
}

/// Saves a new account (no `id`) or an edit; an edit without a password keeps the stored one.
fn save(user_data: &Path, draft: &Value, id: Option<&str>) -> Result<Value, Fault> {
    let _guard = lock();
    let mut accounts = load(user_data);
    let existing = match id {
        Some(id) => Some(
            accounts
                .iter()
                .find(|account| account.id == id)
                .cloned()
                .ok_or_else(|| invalid("Mail account not found"))?,
        ),
        None => None,
    };
    let clean = draft_of(draft);
    let secrets = secrets(user_data);
    let editing = existing
        .as_ref()
        .is_some_and(|account| !needs_reentry(&secrets, &account.id) && secrets.has(&account.id));
    if let Some(problem) = problem(&clean, editing) {
        return Err(invalid(format!("Invalid mail account: {problem}")));
    }
    let label = clean.label.to_lowercase();
    if accounts
        .iter()
        .any(|account| Some(account.id.as_str()) != id && account.label.to_lowercase() == label)
    {
        return Err(invalid(
            "Invalid mail account: label (another account has it)",
        ));
    }
    let account_id = existing
        .as_ref()
        .map_or_else(super::uuid, |account| account.id.clone());
    if let Some(password) = &clean.password {
        secrets.save(&account_id, password)?;
    }
    let stored = Stored {
        id: account_id.clone(),
        label: clean.label,
        host: clean.host,
        // `problem` checked it is a whole number in 1..=65535.
        port: clean.port as u16,
        username: clean.username,
        mailbox: clean.mailbox,
    };
    match accounts.iter_mut().find(|account| account.id == account_id) {
        Some(account) => *account = stored,
        None => accounts.push(stored),
    }
    write(user_data, &accounts)?;
    Ok(state(user_data))
}

fn remove(user_data: &Path, id: &str) -> Result<Value, Fault> {
    let _guard = lock();
    let mut accounts = load(user_data);
    if !accounts.iter().any(|account| account.id == id) {
        return Err(invalid("Mail account not found"));
    }
    accounts.retain(|account| account.id != id);
    secrets(user_data).remove(id);
    write(user_data, &accounts)?;
    Ok(state(user_data))
}

/// The account an email routine names, by id or label (case aside).
fn resolve(user_data: &Path, name: &str) -> Option<Stored> {
    let wanted = name.trim().to_lowercase();
    load(user_data)
        .into_iter()
        .find(|account| account.id == name.trim() || account.label.to_lowercase() == wanted)
}

fn password(user_data: &Path, id: &str) -> Result<String, Fault> {
    let secrets = secrets(user_data);
    let failure = |reason| {
        Fault::new(
            "mail_password",
            match reason {
                Unread::Missing => {
                    "no password is stored for this account (Settings › Schedules › Email accounts)"
                }
                Unread::Reentry => {
                    "its stored password cannot be read without macOS asking for your login password; enter it again in Settings › Schedules › Email accounts"
                }
                Unread::Unreadable => {
                    "its stored password could not be read on this computer; enter it again in Settings"
                }
            },
        )
    };
    if test_would_ask() && secrets.has(id) {
        return Err(failure(Unread::Reentry));
    }
    secrets.read(id).map_err(failure)
}

/// The login a poll makes: never part of the account's state, an event, a log or a page's answer.
fn connection(user_data: &Path, account: &Stored) -> Result<Value, Fault> {
    Ok(json!({
        "host": account.host,
        "port": account.port,
        // A test launch reaches its fake IMAP server over plain TCP on this computer; a real launch always uses TLS.
        "plainLoopback": std::env::var_os("MOMO_TEST_IMAP_PLAIN").is_some_and(|value| !value.is_empty()),
        "login": {
            "username": account.username,
            "password": password(user_data, &account.id)?,
            "mailbox": account.mailbox,
        },
        "timeoutMs": TIMEOUT_MS,
    }))
}

/// A routine's mailbox by name (`schedules.routineAsk` `email`): a bot's Gmail (`google:<email>`) with a fresh access
/// token, else one of the owner's accounts; null when none has that name.
pub(super) async fn poll_account(user_data: &Path, name: &str) -> Result<Value, Fault> {
    if name.starts_with(GMAIL) {
        return bot_connectors::gmail_mailbox(user_data, name).await;
    }
    let Some(account) = resolve(user_data, name) else {
        return Ok(Value::Null);
    };
    let address = if account.username.contains('@') {
        account.username.clone()
    } else {
        String::new()
    };
    Ok(json!({
        "id": account.id,
        "label": account.label,
        "address": address,
        "connection": connection(user_data, &account)?,
    }))
}

/// Logs in and opens the mailbox once, as a poll does; the reason in words when it cannot.
async fn test(user_data: &Path, id: &str) -> Result<Value, Fault> {
    let account = load(user_data)
        .into_iter()
        .find(|account| account.id == id)
        .ok_or_else(|| invalid("Mail account not found"))?;
    let read = async {
        let connection = connection(user_data, &account)?;
        let mailbox: imap::Mailbox = serde_json::from_value(connection)
            .map_err(|e| Fault::new("internal", e.to_string()))?;
        imap::read_mailbox(&mailbox, None, &Scope::detached()).await
    };
    Ok(match read.await {
        Ok(read) => json!({ "ok": true, "messages": read.exists }),
        Err(fault) => json!({ "ok": false, "error": fault.message }),
    })
}

#[derive(Deserialize, Default)]
struct Request {
    #[serde(default)]
    action: Value,
    #[serde(default)]
    id: Value,
    #[serde(default)]
    draft: Value,
}

/// `mail-accounts:command`'s request.
pub async fn command(user_data: &Path, request: &Value) -> Result<Value, Fault> {
    let request: Request = serde_json::from_value(request.clone()).unwrap_or_default();
    let id = request.id.as_str();
    match (request.action.as_str(), id) {
        (Some("list"), _) => Ok(state(user_data)),
        (Some("save"), _) if request.draft.is_object() => save(user_data, &request.draft, id),
        (Some("remove"), Some(id)) => remove(user_data, id),
        (Some("test"), Some(id)) => test(user_data, id).await,
        _ => Err(invalid("Invalid mail accounts request")),
    }
}
