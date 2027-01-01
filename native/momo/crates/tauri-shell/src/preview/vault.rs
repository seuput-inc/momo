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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    route: Option<Route>,
}

#[derive(Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Route {
    start: String,
    mode: Mode,
}

#[derive(Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Mode {
    Iframe,
    Sso,
}

impl Entry {
    fn start(&self) -> &str {
        self.route.as_ref().map_or(&self.url, |route| &route.start)
    }

    fn iframe(&self) -> bool {
        self.route.as_ref().is_some_and(|r| r.mode == Mode::Iframe)
    }

    fn private_url(&self) -> &str {
        if self.iframe() {
            self.start()
        } else {
            &self.url
        }
    }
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
            && e.route
                .as_ref()
                .is_none_or(|r| address(&r.start).as_ref() == Some(&r.start) && r.start != e.url)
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
                route: match request.get("route") {
                    None => None,
                    Some(value) => {
                        let mut route: Route = serde_json::from_value(value.clone()).ok()?;
                        route.start = address(&route.start)?;
                        Some(route)
                    }
                },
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
            if list.iter().any(|old| {
                old.url == e.url
                    && old.route == e.route
                    && old.account == e.account
                    && old.field == e.field
            }) {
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

type VaultResult<T> = Result<T, &'static str>;

fn source(url: &str) -> VaultResult<()> {
    if !Url::parse(url).is_ok_and(|url| url.scheme() == "https") {
        return Err("vault_https_required");
    }
    if address(url).as_deref() != Some(url) {
        return Err("vault_unsafe_url");
    }
    Ok(())
}

fn references(entries: Vec<Entry>, url: &str, common: bool) -> Value {
    let mut ids = vec![];
    let mut items = vec![];
    for e in entries.into_iter().filter(|e| e.start() == url) {
        if common {
            // Account labels, field names and URL paths stay in the native prompt.
            items.push(json!({"id":e.id,"origin":origin(&e.url)}));
        }
        ids.push(e.id);
    }
    let mut result = json!({"ids":ids});
    if common {
        result["items"] = Value::Array(items);
    }
    result
}

fn origin(url: &str) -> String {
    Url::parse(url)
        .map(|u| u.origin().ascii_serialization())
        .unwrap_or_default()
}

pub(super) async fn list(
    url: String,
    common: bool,
    grant: &super::tabs::VaultGrant,
) -> VaultResult<Value> {
    source(&url)?;
    grant.document(&url).await.ok_or("vault_grant_changed")?;
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = RECORDS.lock().ok()?;
        Some(references(entries(&runtime().user_data)?, &url, common))
    })
    .await
    .ok()
    .flatten()
    .ok_or("vault_unavailable")
}

fn question(lang: labels::Lang, e: &Entry) -> MessageBoxSpec {
    let mode = match e.route.as_ref().map(|r| &r.mode) {
        Some(Mode::Iframe) => "preview.vault.iframe",
        Some(Mode::Sso) => "preview.vault.sso",
        None => "preview.vault.direct",
    };
    let detail = labels::fill(
        lang,
        "preview.vault.details",
        &[
            ("start", e.start()),
            ("source", &origin(e.start())),
            ("destination", &origin(&e.url)),
            ("url", &e.url),
            ("mode", labels::text(lang, mode)),
            ("account", &e.account),
            ("field", &e.field),
        ],
    );
    MessageBoxSpec::from_json(&json!({
        "type":"question",
        "message":labels::text(lang,"preview.vault.ask"),
        "detail":detail,
        "buttons":[labels::text(lang,"preview.vault.deny"),labels::text(lang,"preview.vault.allow")],
        "defaultId":0,"cancelId":0
    }))
}

async fn approved(win: u64, e: &Entry) -> VaultResult<()> {
    let (send, receive) = oneshot::channel();
    dialog::present(
        Some(win),
        "preview.vault".into(),
        dialog::Dialog::Message(question(crate::tray::language(), e)),
        move |answer| {
            let _ = send.send(answer.is_ok_and(|a| a["response"] == 1));
        },
    );
    await_approval(receive).await
}

async fn await_approval(receive: oneshot::Receiver<bool>) -> VaultResult<()> {
    match tokio::time::timeout(Duration::from_secs(60), receive).await {
        Ok(Ok(true)) => Ok(()),
        _ => Err("vault_not_approved"),
    }
}

struct Site(url::Origin, Option<String>);
impl NavigationHandler for Site {
    fn allow(&self, navigation: Navigation) -> Pin<Box<dyn Future<Output = bool> + Send>> {
        let allowed = Url::parse(&navigation.url).is_ok_and(|u| {
            (u.origin() == self.0 || self.1.as_deref() == Some(u.as_str()))
                && u.username().is_empty()
                && u.password().is_none()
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
    page.navigate(entry.private_url()).await.ok()?;
    Some(page)
}

// Resolve only a direct, visible iframe with the saved HTTPS src. A child in
// another renderer has its own CDP session. Its target ID must come from the
// inspected owner node in this private browser, never from the agent.
async fn frame_owner(browser: &Browser, page: &Page, parent: &str, login: &str) -> Option<String> {
    let root = Target::new(browser, &page.session_id);
    let world = root.isolated_world("momo-vault-owner").await.ok()?;
    let owner = root.command("Runtime.callFunctionOn", json!({
        "executionContextId":world, "awaitPromise":true,
        "arguments":[{"value":parent},{"value":login}],
        "functionDeclaration":r#"async function(parent,login) {
            if(document.readyState!=='complete') await new Promise(done=>window.addEventListener('load',done,{once:true}));
            if(window!==top || !isSecureContext || location.href!==parent || window.origin!==location.origin) return null;
            const frames=Array.from(document.querySelectorAll('iframe')).filter(f=>f.src===login);
            if(frames.length!==1) return null;
            const f=frames[0];
            if(f.hasAttribute('sandbox') || f.hasAttribute('srcdoc') || !f.checkVisibility({checkOpacity:true,checkVisibilityCSS:true})) return null;
            const r=f.getBoundingClientRect();
            return r.width>0 && r.height>0 && document.elementFromPoint(r.left+r.width/2,r.top+r.height/2)===f ? f : null;
        }"#
    })).await.ok()?;
    let object = owner.pointer("/result/objectId")?.as_str()?;
    let described = root
        .command("DOM.describeNode", json!({"objectId":object}))
        .await
        .ok()?;
    described
        .pointer("/node/frameId")?
        .as_str()
        .map(str::to_owned)
}

async fn login_frame(
    browser: &Browser,
    page: &Page,
    parent: &str,
    login: &str,
) -> Option<(String, String)> {
    let frame = frame_owner(browser, page, parent, login).await?;
    let root = Target::new(browser, &page.session_id);
    let tree = root.command("Page.getFrameTree", json!({})).await.ok()?;
    let top = &tree["frameTree"]["frame"];
    if !matches_frame(top, parent) {
        return None;
    }
    if let Some(child) = tree["frameTree"]["childFrames"]
        .as_array()
        .and_then(|children| children.iter().find(|child| child["frame"]["id"] == frame))
    {
        return matches_frame(&child["frame"], login).then(|| (page.session_id.clone(), frame));
    }
    let info = browser
        .command("Target.getTargetInfo", json!({"targetId":frame}), None)
        .await
        .ok()?;
    let info = &info["targetInfo"];
    if info["type"] != "iframe" || info["targetId"] != frame || info["url"] != login {
        return None;
    }
    let attached = browser
        .command(
            "Target.attachToTarget",
            json!({"targetId":frame,"flatten":true}),
            None,
        )
        .await
        .ok()?;
    let session = attached["sessionId"].as_str()?;
    let child = Target::new(browser, session)
        .command("Page.getFrameTree", json!({}))
        .await
        .ok()?;
    let child = &child["frameTree"]["frame"];
    (child["id"] == frame && matches_frame(child, login)).then(|| (session.to_owned(), frame))
}

pub(super) fn matches_frame(frame: &Value, url: &str) -> bool {
    frame["url"] == url
        && frame["securityOrigin"] == origin(url)
        && frame.get("unreachableUrl").is_none()
        && frame.get("urlFragment").is_none()
}

// Keep only the private process alive until the person closes the page or
// revokes the credential. No browser event or error crosses this boundary.
async fn keep_private(
    browser: Arc<Browser>,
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
) -> VaultResult<()> {
    source(&url)?;
    let deadline = std::time::Instant::now() + Duration::from_secs(90);
    let _permit = PROMPT.try_acquire().map_err(|_| "vault_busy")?;
    let document = grant.document(&url).await.ok_or("vault_grant_changed")?;
    let revoked = REVOKED.subscribe();
    let lookup = id.clone();
    let entry = tauri::async_runtime::spawn_blocking(move || {
        let _guard = RECORDS.lock().ok()?;
        Record::load(&runtime().user_data, &lookup).map(|r| r.entry)
    })
    .await
    .ok()
    .flatten()
    .ok_or("vault_invalid_reference")?;
    if entry.start() != url {
        return Err("vault_origin_mismatch");
    }
    if !grant.current() {
        return Err("vault_grant_changed");
    }
    approved(win, &entry).await?;
    if grant.document(&url).await.as_ref() != Some(&document) {
        return Err("vault_grant_changed");
    }
    let config = LaunchConfig {
        executable: crate::runtime_inputs::preview_binary()
            .map_err(|_| "vault_browser_unavailable")?,
        profile_root: runtime().preview.profile_root.clone(),
        command_timeout: LaunchConfig::COMMAND_TIMEOUT,
    };
    let site = Url::parse(&entry.url).map_err(|_| "vault_unsafe_url")?;
    let browser = Browser::launch_private_window(
        config,
        Arc::new(Site(
            site.origin(),
            entry.iframe().then(|| entry.start().to_owned()),
        )),
    )
    .await
    .map_err(|_| "vault_private_browser_failed")?;
    let browser = Arc::new(browser);
    let events = browser.subscribe();
    let result = async {
        let page = private_page(&browser, &entry)
            .await
            .ok_or("vault_navigation_refused")?;
        let (session, frame) = if entry.iframe() {
            let (session, frame) = login_frame(&browser, &page, entry.start(), &entry.url)
                .await
                .ok_or("vault_frame_mismatch")?;
            (session, Some(frame))
        } else {
            (page.session_id.clone(), None)
        };
        let target = Target::new(&browser, &session);
        let object =
            accessibility::password_object(&target, &entry.url, &entry.field, frame.as_deref())
                .await
                .ok_or("vault_field_unavailable")?;
        if grant.document(&url).await.as_ref() != Some(&document) {
            return Err("vault_grant_changed");
        }
        if let Some(expected) = frame
            && frame_owner(&browser, &page, entry.start(), &entry.url)
                .await
                .as_ref()
                != Some(&expected)
        {
            return Err("vault_frame_mismatch");
        }
        // Reload the immutable record after approval. A removal wins even
        // while the user is deciding or Chromium is navigating.
        let pipe = Arc::clone(&browser);
        let command = tauri::async_runtime::spawn_blocking(move || {
            let _guard = RECORDS.lock().map_err(|_| "vault_unavailable")?;
            let record = Record::load(&runtime().user_data, &entry.id).ok_or("vault_revoked")?;
            if record.entry != entry {
                return Err("vault_revoked");
            }
            if std::time::Instant::now() >= deadline {
                return Err("vault_expired");
            }
            let command = grant
                .with_access(|| {
                    pipe.submit_command(
                        "Runtime.callFunctionOn",
                        password_call(&object, &record),
                        Some(&session),
                    )
                })
                .ok_or("vault_grant_changed")?
                .map_err(|_| "vault_private_browser_failed")?;
            Ok((page, command))
        })
        .await
        .map_err(|_| "vault_unavailable")??;
        let (page, reply) = command;
        let response = reply
            .receive()
            .await
            .map_err(|_| "vault_private_browser_failed")?;
        filled(&response)
            .then_some(page)
            .ok_or("vault_field_refused")
    }
    .await;
    match result {
        Ok(page) => {
            tauri::async_runtime::spawn(keep_private(browser, page, id, revoked, events));
            Ok(())
        }
        Err(code) => {
            let _ = browser.shutdown().await;
            Err(code)
        }
    }
}

fn password_call(object: &str, record: &Record) -> Value {
    json!({
        "objectId":object,
        "functionDeclaration":include_str!("vault_fill.js"),
        "arguments":[{"value":record.entry.url},{"value":record.entry.field},{"value":record.secret},{"value":record.entry.private_url()}],
        "returnByValue":true
    })
}

fn filled(response: &Value) -> bool {
    response.get("exceptionDetails").is_none()
        && response.pointer("/result/value") == Some(&Value::Bool(true))
}

#[cfg(test)]
mod tests;
