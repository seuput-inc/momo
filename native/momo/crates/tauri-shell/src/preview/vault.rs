//! Only an authenticated local app document can manage records. The relay can
//! name a record, never supply the destination, field, value or approval.
//! A debugger already on a page could have installed observers before a fill.
//! Open the approved URL in a new private Preview process instead. Its page
//! is never registered with Pages, sessions, the event observer or the relay.
use super::{accessibility, target::Target};
use crate::{ipc_router::Caller, labels, native_chrome::dialog, runtime};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use shell_core::{dialog_spec::MessageBoxSpec, preview_vault as store};
use shell_preview::{
    Browser, LaunchConfig, Navigation, NavigationHandler, Page, Viewport, profiles::valid_id,
};
use std::path::Path;
use std::pin::Pin;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;
use tokio::sync::{Semaphore, broadcast, oneshot};
use url::Url;

// Serialize removal with the last check and synchronous enqueue to the private
// pipe. Neither a prompt nor browser I/O holds this lock.
static RECORDS: Mutex<()> = Mutex::new(());
static REVOKED: LazyLock<broadcast::Sender<String>> = LazyLock::new(|| broadcast::channel(32).0);
static PROMPT: Semaphore = Semaphore::const_new(1);

#[derive(Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Entry {
    id: String,
    url: String,
    account: String,
    field: String,
}

// No Debug implementation. Only Entry can cross the management boundary.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Record {
    entry: Entry,
    secret: String,
}

fn address(raw: &str) -> Option<String> {
    let url = Url::parse(raw).ok()?;
    (url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.domain().is_some()
        && url.query().is_none()
        && url.fragment().is_none()
        && url.as_str().len() <= 512
        && !raw.contains(['\\', '\n', '\r', '\t']))
    .then(|| url.into())
}

impl Record {
    fn valid(&self, id: &str) -> bool {
        let e = &self.entry;
        let label = |s: &str| {
            !s.trim().is_empty()
                && s.len() <= 128
                && s.chars()
                    .all(|c| c.is_alphanumeric() || " -_.@+[]".contains(c))
        };
        valid_id(id)
            && e.id == id
            && address(&e.url).as_ref() == Some(&e.url)
            && label(&e.account)
            && label(&e.field)
            && !self.secret.is_empty()
            && self.secret.len() <= 4096
            && !self.secret.contains(['\0', '\r', '\n'])
    }

    fn load(root: &Path, id: &str) -> Option<Self> {
        let record: Self = serde_json::from_str(&store::get(root, id).ok()?).ok()?;
        record.valid(id).then_some(record)
    }
}

fn entries(root: &Path) -> Option<Vec<Entry>> {
    store::ids(root)
        .ok()?
        .iter()
        .map(|id| Record::load(root, id).map(|r| r.entry))
        .collect()
}

fn update(root: &Path, request: &Value) -> Option<Vec<Entry>> {
    let _lock = RECORDS.lock().ok()?;
    let text = |key: &str| request.get(key)?.as_str().map(str::to_owned);
    match request["action"].as_str()? {
        "vaultSave" => {
            let mut bytes = [0u8; 16];
            getrandom::fill(&mut bytes).ok()?;
            let id = format!("{:032x}", u128::from_be_bytes(bytes));
            let entry = Entry {
                id,
                url: address(&text("url")?)?,
                account: text("account")?,
                field: text("field")?,
            };
            let record = Record {
                entry,
                secret: text("secret")?,
            };
            let e = &record.entry;
            if !record.valid(&e.id) {
                return None;
            }
            let mut list = entries(root)?;
            if list
                .iter()
                .any(|old| old.url == e.url && old.account == e.account && old.field == e.field)
            {
                return None;
            }
            store::put(root, &e.id, &serde_json::to_string(&record).ok()?).ok()?;
            list.push(record.entry);
            Some(list)
        }
        "vaultRemove" => {
            let id = text("id")?;
            if !valid_id(&id) {
                return None;
            }
            store::remove(root, &id).ok()?;
            let _ = REVOKED.send(id);
            entries(root)
        }
        "vaultList" => entries(root),
        _ => None,
    }
}

pub(crate) fn manage(caller: &Caller, args: &Value) -> Result<Value, Value> {
    let failed = || json!({"code":"failed","message":"Preview vault unavailable"});
    let identity = caller
        .page()
        .filter(|i| i.win.is_some())
        .ok_or_else(failed)?;
    crate::ensure_current(*identity).map_err(|_| failed())?;
    let list = update(&runtime().user_data, &args[0]).ok_or_else(failed)?;
    Ok(json!(list))
}

fn references(entries: Vec<Entry>, url: &str) -> Vec<String> {
    entries
        .into_iter()
        .filter(|e| e.url == url)
        .map(|e| e.id)
        .collect()
}

pub(super) async fn list(url: String) -> Vec<String> {
    tauri::async_runtime::spawn_blocking(move || {
        let Ok(_guard) = RECORDS.lock() else {
            return vec![];
        };
        references(entries(&runtime().user_data).unwrap_or_default(), &url)
    })
    .await
    .unwrap_or_default()
}

fn question(lang: labels::Lang, e: &Entry) -> MessageBoxSpec {
    MessageBoxSpec::from_json(&json!({
        "type":"question",
        "message":labels::text(lang,"preview.vault.ask"),
        "detail":labels::fill(lang,"preview.vault.details",&[("url",&e.url),("account",&e.account),("field",&e.field)]),
        "buttons":[labels::text(lang,"preview.vault.deny"),labels::text(lang,"preview.vault.allow")],
        "defaultId":0,"cancelId":0
    }))
}

async fn approved(win: u64, e: &Entry) -> bool {
    let (send, receive) = oneshot::channel();
    dialog::present(
        Some(win),
        "preview.vault".into(),
        dialog::Dialog::Message(question(crate::tray::language(), e)),
        move |answer| {
            let _ = send.send(answer.is_ok_and(|a| a["response"] == 1));
        },
    );
    matches!(
        tokio::time::timeout(Duration::from_secs(60), receive).await,
        Ok(Ok(true))
    )
}

struct Site(url::Origin);
impl NavigationHandler for Site {
    fn allow(&self, navigation: Navigation) -> Pin<Box<dyn Future<Output = bool> + Send>> {
        let allowed = Url::parse(&navigation.url).is_ok_and(|u| {
            u.origin() == self.0 && u.username().is_empty() && u.password().is_none()
        });
        Box::pin(async move { allowed })
    }
}

async fn private_page(browser: &Browser, entry: &Entry) -> Option<Page> {
    let partition = browser.create_partition().await.ok()?;
    let page = browser
        .create_page(
            &partition,
            Viewport {
                width: 1024,
                height: 768,
                device_scale_factor: 1.0,
            },
        )
        .await
        .ok()?;
    page.command("Emulation.clearDeviceMetricsOverride", json!({}))
        .await
        .ok()?;
    page.navigate(&entry.url).await.ok()?;
    Some(page)
}

// Keep only the private process alive until the person closes the page or
// revokes the credential. No browser event or error crosses this boundary.
async fn keep_private(
    browser: Browser,
    page: Page,
    id: String,
    mut revoked: broadcast::Receiver<String>,
    mut events: shell_preview::EventReceiver,
) {
    loop {
        tokio::select! {
            event=events.recv()=>match event {
                Ok(event) if event.method!="Target.detachedFromTarget" || event.params["sessionId"]!=page.session_id=>{},
                _=>break
            },
            result=revoked.recv()=>match result{
                Ok(other) if other!=id=>{},
                _=>break
            }
        }
    }
    let _ = browser.shutdown().await;
}

pub(super) async fn fill(
    win: u64,
    url: String,
    id: String,
    grant: super::tabs::VaultGrant,
) -> bool {
    let Ok(_permit) = PROMPT.try_acquire() else {
        return false;
    };
    let revoked = REVOKED.subscribe();
    let lookup = id.clone();
    let Ok(Some(entry)) = tauri::async_runtime::spawn_blocking(move || {
        let _guard = RECORDS.lock().ok()?;
        Record::load(&runtime().user_data, &lookup).map(|r| r.entry)
    })
    .await
    else {
        return false;
    };
    if entry.url != url || !grant.current() || !approved(win, &entry).await || !grant.current() {
        return false;
    }
    let Ok(executable) = crate::runtime_inputs::preview_binary() else {
        return false;
    };
    let config = LaunchConfig {
        executable,
        profile_root: runtime().preview.profile_root.clone(),
        command_timeout: LaunchConfig::COMMAND_TIMEOUT,
    };
    let Ok(site) = Url::parse(&url) else {
        return false;
    };
    let Ok(browser) = Browser::launch_private_window(config, Arc::new(Site(site.origin()))).await
    else {
        return false;
    };
    let events = browser.subscribe();
    let result = async {
        let page = private_page(&browser, &entry).await?;
        let target = Target::new(&browser, &page.session_id);
        let object = accessibility::password_object(&target, &entry.url, &entry.field).await?;
        // Reload the immutable record after approval. A removal wins even
        // while the user is deciding or Chromium is navigating.
        let command = tauri::async_runtime::spawn_blocking(move || {
            let _guard = RECORDS.lock().ok()?;
            let record = Record::load(&runtime().user_data, &entry.id)?;
            if record.entry != entry {
                return None;
            }
            let command = grant.with_access(|| {
                page.submit_command("Runtime.callFunctionOn", password_call(&object, &record))
                    .ok()
            })??;
            Some((page, command))
        })
        .await
        .ok()??;
        let (page, reply) = command;
        let response = reply.receive().await.ok()?;
        filled(&response).then_some(page)
    }
    .await;
    if let Some(page) = result {
        tauri::async_runtime::spawn(keep_private(browser, page, id, revoked, events));
        true
    } else {
        let _ = browser.shutdown().await;
        false
    }
}

fn password_call(object: &str, record: &Record) -> Value {
    json!({
        "objectId":object,
        "functionDeclaration":include_str!("vault_fill.js"),
        "arguments":[{"value":record.entry.url},{"value":record.entry.field},{"value":record.secret}],
        "returnByValue":true
    })
}

fn filled(response: &Value) -> bool {
    response.get("exceptionDetails").is_none()
        && response.pointer("/result/value") == Some(&Value::Bool(true))
}

#[cfg(test)]
mod tests;
