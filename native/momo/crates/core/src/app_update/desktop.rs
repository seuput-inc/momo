//! Native adapter for the appUpdate owner. The shell keeps the verified
//! destination and the approved restart, never network credentials or URLs.
use super::{App, KIND, LIVE, background_work, cache, close};
use crate::hub::{self, Local, LocalFuture, call_desktop};
use crate::ipc::shell_request;
use crate::server::Fault;
use crate::tailscale::compare_versions;
use serde_json::{Value, json};
use std::cmp::Ordering;
use std::path::{Path, PathBuf};
use std::rc::Rc;

const DESKTOP: u64 = 4;
const API: &str = "https://api.github.com/repos/seuput-inc/momo";

fn current() -> Option<Rc<App>> {
    LIVE.with(|apps| apps.borrow().get(&DESKTOP).cloned())
        .filter(|app| app.opts.desktop.is_some())
}

fn format(version: &str, compat: &Value) -> Option<u64> {
    let mut found = None;
    for step in compat["dataFormats"].as_array()? {
        let n = step["format"].as_u64().filter(|n| *n > 0)?;
        if !compare_versions(version, step["since"].as_str()?)?.is_lt()
            && found.is_none_or(|old| old < n)
        {
            found = Some(n)
        }
    }
    found
}

pub(crate) fn open_desktop(tools: &Value) -> Result<(), Fault> {
    let mut desktop = tools["appUpdate"].clone();
    desktop["packaged"] = tools["packaged"].clone();
    desktop["arch"] = tools["arch"].clone();
    let packaged = tools["packaged"] == true;
    let ms = |key: &str| {
        std::env::var(key)
            .ok()?
            .parse::<u64>()
            .ok()
            .filter(|n| *n > 0)
    };
    let version = tools["appVersion"].as_str().unwrap_or("0.0.0");
    let own = format(version, &desktop["compat"]).unwrap_or((1 << 53) - 1);
    let opts = json!({"desktop":desktop,"version":version,"userData":tools["userData"],
        "mode":desktop["mode"].as_str().unwrap_or("manual"),"ownFormat":own,
        "local":desktop["local"],"checkEnabled":packaged || std::env::var("OMP_DEV_UPDATE_CHECK").as_deref()==Ok("1"),
        "countdownMs":ms("OMP_DEV_UPDATE_AUTO_COUNTDOWN_MS"),
        "maxWaitMs":if packaged {None} else {ms("OMP_DEV_UPDATE_AUTO_MAX_WAIT_MS")}});
    hub::open_local(&KIND, DESKTOP, &opts, Local { push, ask })?;
    let app = current().expect("opened app updater");
    app.facts.borrow_mut().opening = true;
    if desktop["status"]["state"] == "downloaded" {
        app.publish(desktop["status"].clone());
    }
    Ok(())
}

pub(crate) fn close_desktop() {
    if current().is_some() {
        close(DESKTOP);
    }
}

pub(crate) fn desktop_progress(progress: Value) {
    if progress["id"] != DESKTOP {
        return;
    }
    hub::post(move || {
        let Some(app) = current() else { return };
        let mut status = app.status();
        if status["state"] == "downloading"
            && let Some(total) = progress["total"].as_f64().filter(|n| *n > 0.0)
        {
            status["percent"] = json!(
                (100.0 * progress["received"].as_f64().unwrap_or_default() / total)
                    .round()
                    .clamp(0.0, 100.0) as u64
            );
            app.publish(status);
        }
    });
}

pub(super) async fn before_tick(app: &Rc<App>) -> bool {
    if app.facts.borrow().opening {
        let Ok(started) = shell_request::<Value>("update.ready", &Value::Null).await else {
            return false;
        };
        if !started.is_object() || *app.stop_pruning.borrow() {
            return false;
        }
        app.facts.borrow_mut().opening = false;
        app.note_data_format();
        app.held
            .replace(started["held"].as_str().map(str::to_owned));
        app.local.borrow_mut().last = started["local"].clone();
        for line in started["logs"].as_array().into_iter().flatten() {
            app.log("swap", line)
        }
        if app.desktop()["packaged"] == true
            && let Some(root) = app.desktop()["cache"].as_str()
        {
            hub::spawn(cache::startup(
                root.into(),
                app.opts.version.clone(),
                app.out,
                app.stop_pruning.subscribe(),
            ));
        }
    }
    if app.status()["state"] == "downloaded" {
        let Ok(facts) = shell_request::<Value>("update.facts", &Value::Null).await else {
            return false;
        };
        let mut current = app.facts.borrow_mut();
        current.focused = facts["focused"] != false;
        current.busy = crate::remote::devices::host_restart_busy().unwrap_or(true);
    }
    !*app.stop_pruning.borrow()
}

fn push(_: u64, item: Value) {
    let Some(app) = current() else { return };
    match item["k"].as_str() {
        Some("status") => {
            momo_base::ipc::pages::broadcast("updater:status", item["status"].clone())
        }
        Some("log") => crate::tools::desktop_log(
            "app-update",
            item["area"].as_str().unwrap_or_default(),
            &item["details"],
        ),
        Some("local") => hub::spawn(async move {
            let _ = shell_request::<Value>("update.local", &item["snapshot"]).await;
        }),
        Some("install") => hub::spawn(async move {
            let mut status = app.status();
            let params = json!({"trigger":item["trigger"],"retryFailed":item["retryFailed"],"version":status["version"]});
            if let Err(error) = shell_request::<Value>("update.install", &params).await
                && !*app.stop_pruning.borrow()
            {
                app.log(
                    "swap",
                    &json!({"event":"installer-start-failed","reason":error.code}),
                );
                status["installing"] = false.into();
                app.publish(status);
            }
        }),
        _ => {}
    }
}

fn ask(_: u64, question: &str, p: Value) -> LocalFuture<Result<Value, Fault>> {
    let question = question.to_owned();
    Box::pin(async move {
        let closed = || Fault::new("closed", "The app updater closed");
        let app = current().ok_or_else(closed)?;
        let mut stop = app.stop_pruning.subscribe();
        tokio::select! {
            biased;
            _=stop.wait_for(|stop| *stop)=>Err(closed()),
            answer=app.answer(&question,&p)=>answer,
        }
    })
}

impl App {
    fn desktop(&self) -> &Value {
        self.opts.desktop.as_ref().expect("native updater")
    }

    async fn network(&self, method: &str, mut params: Value) -> Result<Value, Fault> {
        if let Some(tools) = crate::tools::active_instance() {
            params["proxy"] = json!(tools.proxy().await.url);
        }
        if self.desktop()["packaged"] != true
            && let Ok(mirror) = std::env::var("MOMO_TEST_UPDATE_MIRROR")
        {
            params["mirror"] = json!(mirror);
        }
        call_desktop(method, params).await
    }

    async fn answer(&self, q: &str, p: &Value) -> Result<Value, Fault> {
        let labels = &self.desktop()["labels"];
        match q {
            "ghRunner" => Ok(json!({
                "bin":momo_base::launch::executable_name("gh",crate::run::host_platform()),
                "env":{"GH_PROMPT_DISABLED":"1"},"spawnEnv":true,"args":[],"timeoutMs":5000,"maxBytes":1048576
            })),
            "storedToken" | "saveToken" | "clearToken" | "tokenInfo" | "openImage" => {
                shell_request(&format!("update.{q}"),p).await
            }
            "confirm" => self.confirm_restart().await,
            "access" => self.network(
                "updateFeed.repoAccess",
                json!({"url":API,"token":p["token"],"timeoutMs":10000,"accept":"application/vnd.github+json"}),
            ).await,
            // Only the fixed error identifiers below go to the log. A provider's
            // diagnostic may include credentials or a signed asset URL.
            "scrub" => Ok(p["detail"].clone()),
            "lookup" if !self.opts.check_enabled => {
                Ok(json!({"skipped":true,"message":labels["noResult"]}))
            }
            "lookup" => Ok(self.lookup(&p["token"]).await.unwrap_or_else(|e| {
                let key = match e.code.as_ref() {
                    "ERR_MOMO_UPDATE_METADATA" => "releaseInvalid",
                    "ERR_MOMO_UPDATE_PLATFORM" => "installerMissing",
                    _ => "checkFailed",
                };
                json!({"error":{"code":e.code,"detail":e.code,"message":labels[key]}})
            })),
            "transfer" => Ok(self.transfer(&p["offer"],&p["token"]).await.unwrap_or_else(|e| {
                let key = if e.code=="update_hash" {"hashMismatch"} else {"downloadFailed"};
                json!({"reason":e.code,"failure":{"state":"error","message":labels[key],"showInBanner":p["manual"]}})
            })),
            "prepareLocal" => Ok(self.prepare_local(p)),
            "inspectLocal" => self.inspect(p).await,
            "stageLocal" => {
                let info=json!({"version":p["candidate"]["version"],"mode":self.opts.mode,"local":true});
                self.verified(&info,&self.local_path(), &Value::Null).await
            }
            "dropLocal" => {
                let _=tokio::fs::remove_file(self.local_path()).await;
                shell_request("update.dropLocal",p).await
            }
            _ => Err(Fault::new("unsupported",format!("Unknown app update callback {q}"))),
        }
    }

    async fn confirm_restart(&self) -> Result<Value, Fault> {
        let file = self.opts.user_data.join("prefs.json");
        if crate::prefs::get(&file.to_string_lossy(), "resumeInterrupted")?
            == Some(Value::Bool(false))
        {
            return shell_request("update.confirm", &Value::Null).await;
        }
        let work = background_work::desktop().await;
        if work.subagents + work.jobs + work.unknown == 0 {
            return Ok(Value::Bool(true));
        }
        shell_request("update.confirm", &json!(work)).await
    }

    async fn lookup(&self, token: &Value) -> Result<Value, Fault> {
        let prerelease = self.desktop()["packaged"] != true
            && std::env::var("OMP_DEV_UPDATE_PRERELEASE").as_deref() == Ok("1");
        let endpoint = if prerelease {
            "releases?per_page=30"
        } else {
            "releases/latest"
        };
        let response = self.network(
            "updateFeed.fetch",
            json!({"url":format!("{API}/{endpoint}"),"token":token,"timeoutMs":15000,"accept":"application/vnd.github+json"}),
        ).await?;
        match response["status"].as_u64() {
            Some(200..=299) => {}
            Some(404) => {
                return Err(Fault::new(
                    "ERR_UPDATER_LATEST_VERSION_NOT_FOUND",
                    "No published release",
                ));
            }
            _ => {
                return Err(Fault::new(
                    "ERR_MOMO_RELEASE_LOOKUP",
                    "Release lookup failed",
                ));
            }
        }
        let platform = if cfg!(windows) { "windows" } else { "mac" };
        let installer = call_desktop(
            "updateFeed.resolve",
            json!({"platform":platform,"payload":response["body"],"allowPrerelease":prerelease,
                "minimumDarwin":self.desktop()["compat"]["minimumDarwin"]}),
        )
        .await?;
        let version = &installer["version"];
        if let Some(minimum) = installer["minimumSystemVersion"].as_str() {
            let order = self.desktop()["os"]["release"]
                .as_str()
                .and_then(|v| compare_versions(v, minimum));
            if !order.is_some_and(|o| o.is_ge()) {
                let macos = minimum
                    .split('.')
                    .next()
                    .and_then(|n| n.parse::<u32>().ok())
                    .filter(|n| *n >= 20)
                    .map(|n| if n <= 24 { n - 9 } else { n.saturating_add(1) });
                let unsupported = order
                    .and(macos)
                    .map(|major| json!({"version":version,"minimumMacOS":major.to_string()}));
                return Ok(
                    json!({"error":{"code":"ERR_MOMO_UPDATE_COMPATIBILITY","unsupported":unsupported,"message":self.desktop()["labels"]["checkFailed"]}}),
                );
            }
        }
        let mut offer =
            json!({"info":{"mode":self.opts.mode,"version":version},"installer":installer});
        if platform == "mac" && self.desktop()["arch"] != "arm64" {
            offer["unsupportedArchitecture"] =
                self.desktop()["labels"]["unsupportedArchitecture"].clone()
        }
        if let Some(notes) = installer["notes"].as_str() {
            let notes = notes.replace("\r\n", "\n");
            let mut sections = notes.split("\n---\n");
            let ko = release_sentence(sections.next().unwrap_or_default());
            let en = release_sentence(sections.next().unwrap_or_default());
            if !ko.is_empty() || !en.is_empty() {
                offer["info"]["summary"] = json!({"ko":ko,"en":en});
            }
        }
        Ok(offer)
    }

    async fn transfer(&self, offer: &Value, token: &Value) -> Result<Value, Fault> {
        let asset = &offer["installer"];
        let info = &offer["info"];
        let missing = || Fault::new("update_missing", "Missing installer");
        let mut params = json!({"id":DESKTOP,"url":asset["assetUrl"],"token":token,"size":asset["file"]["size"],"sha512":asset["file"]["sha512"]});
        let file = match self.opts.mode.as_str() {
            "automatic" => {
                params["cache"] = json!({"current":self.opts.version,"target":info["version"]});
                Path::new(self.desktop()["cache"].as_str().ok_or_else(missing)?)
                    .join("pending")
                    .join(crate::update_feed::WINDOWS_SETUP)
            }
            "relaunch" => {
                let dir = self.opts.user_data.join("updates");
                tokio::fs::create_dir_all(&dir).await.map_err(Fault::io)?;
                let meta = tokio::fs::symlink_metadata(&dir).await.map_err(Fault::io)?;
                if !meta.is_dir() || crate::fs::disk::linked(&meta) {
                    return Err(missing());
                }
                dir.join(asset["macDownloadName"].as_str().ok_or_else(missing)?)
            }
            _ => {
                shell_request::<PathBuf>(
                    "update.destination",
                    &json!({"asset":asset["macDownloadName"]}),
                )
                .await?
            }
        };
        params["file"] = json!(file);
        self.network("updateFeed.download", params).await?;
        self.verified(info, &file, &asset["file"]["sha512"]).await
    }

    async fn verified(&self, info: &Value, file: &Path, sha512: &Value) -> Result<Value, Fault> {
        let params = json!({"sha512":sha512,"version":info["version"],"mode":self.opts.mode,"info":info,"file":file,"local":info["local"]==true,
            "held":self.held.borrow().as_deref().is_some_and(|v|info["version"]==v)});
        shell_request::<Value>("update.verified", &params).await?;
        if self.opts.mode == "relaunch" {
            let _ = tokio::fs::remove_file(file).await;
        }
        if self.opts.mode == "manual" && std::env::var("MOMO_HEADLESS").as_deref() != Ok("1") {
            shell_request::<Value>("update.openImage", &Value::Null).await?;
        }
        Ok(Value::Null)
    }

    fn local_path(&self) -> PathBuf {
        self.opts.user_data.join("updates").join(if cfg!(windows) {
            "momo-local-setup.exe"
        } else {
            "momo-0.0.0-local.dmg"
        })
    }

    fn prepare_local(&self, p: &Value) -> Value {
        if self.opts.mode == "manual" {
            return json!({"reason":"unsupported"});
        }
        let path = p["path"].as_str().unwrap_or_default();
        let win = cfg!(windows);
        if !Path::new(path).is_absolute()
            || path.encode_utf16().count() > 4096
            || path.contains('\0')
            || (win
                && !matches!(Path::new(path).components().next(),Some(std::path::Component::Prefix(prefix)) if matches!(prefix.kind(),std::path::Prefix::Disk(_))))
            || path.split(['/', '\\']).any(|s| matches!(s, "." | ".."))
            || !path
                .to_ascii_lowercase()
                .ends_with(if win { ".exe" } else { ".dmg" })
        {
            return json!({"reason":"path"});
        }
        json!({"platform":if win{"windows"}else{"mac"},"copy":self.local_path()})
    }

    async fn inspect(&self, p: &Value) -> Result<Value, Fault> {
        let windows = p["platform"] == "windows";
        let arch = &self.desktop()["arch"];
        let manifest = if windows {
            windows_manifest(&p["facts"])
        } else {
            shell_request::<Value>("update.inspect",&json!({"dmgPath":p["copy"]})).await?["inspected"].clone()
        };
        let version = manifest["version"].as_str().unwrap_or_default();
        let reason = if !crate::update_feed::is_release_version(version) {
            Some("malformed")
        } else if manifest["bundleId"] != if windows { "Momo" } else { "com.seuput.momo" } {
            Some("identity")
        } else if !manifest["archs"]
            .as_array()
            .is_some_and(|arches| arches.contains(arch))
        {
            Some("arch")
        } else if !windows
            && !compare_versions(
                self.desktop()["os"]["version"].as_str().unwrap_or_default(),
                manifest["minimumSystemVersion"]
                    .as_str()
                    .unwrap_or_default(),
            )
            .is_some_and(|o| o.is_ge())
        {
            Some("system")
        } else {
            match compare_versions(version, &self.opts.version) {
                None => Some("malformed"),
                Some(Ordering::Equal) => Some("same-version"),
                Some(Ordering::Less)
                    if format(version, &self.desktop()["compat"])
                        .is_none_or(|n| n < p["dataFormatSeen"].as_u64().unwrap_or(u64::MAX)) =>
                {
                    Some("data-format")
                }
                _ => None,
            }
        };
        Ok(if let Some(reason) = reason {
            json!({"reason":reason})
        } else {
            json!({"candidate":{"version":version,"platform":p["platform"],"arch":arch,"file":p["file"]}})
        })
    }
}

// The opening paragraph (or first list item) of a published release.
fn release_sentence(notes: &str) -> String {
    let mut lines = notes
        .lines()
        .map(str::trim)
        .skip_while(|line| line.is_empty() || line.starts_with('#'));
    let Some(first) = lines.next() else {
        return String::new();
    };
    if first.starts_with("Requires omp") {
        return String::new();
    }
    let text = if let Some(item) = first
        .strip_prefix("- ")
        .or_else(|| first.strip_prefix("* "))
    {
        item.to_owned()
    } else {
        std::iter::once(first)
            .chain(lines.take_while(|line| !line.is_empty()))
            .collect::<Vec<_>>()
            .join(" ")
    };
    let plain = text.replace("**", "").replace('`', "");
    for (offset, ch) in plain.char_indices() {
        let end = offset + ch.len_utf8();
        if matches!(ch, '.' | '?' | '!' | '。' | '！' | '？')
            && plain[end..].starts_with(char::is_whitespace)
        {
            return plain[..end].to_owned();
        }
    }
    plain
}

fn windows_manifest(facts: &Value) -> Value {
    let fixed = facts["fixedVersion"].as_str();
    let named = facts["productVersion"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let version = named.or(fixed).filter(|version| {
        fixed.is_none_or(|n| {
            compare_versions(version.split(['-', '+']).next().unwrap_or_default(), n)
                == Some(Ordering::Equal)
        })
    });
    let arch = match facts["machine"].as_str() {
        Some("i386" | "x64") => "x64",
        Some("arm64") => "arm64",
        _ => "",
    };
    json!({"version":version,"bundleId":facts["productName"].as_str().map(str::trim),"archs":[arch]})
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn summary_keeps_the_first_release_sentence_or_list_item() {
        assert_eq!(
            release_sentence("## Notes\n\n* **Fast** `tabs`. More detail.\n* New"),
            "Fast tabs."
        );
        assert_eq!(
            release_sentence("첫 문장이\n이어집니다. 다음입니다."),
            "첫 문장이 이어집니다."
        );
        assert!(release_sentence("Requires omp **19.2**").is_empty());
    }

    #[test]
    fn local_build_format_and_cpu_are_checked_before_switching() {
        let compat =
            json!({"dataFormats":[{"since":"0.0.0","format":1},{"since":"2.0.0","format":2}]});
        assert_eq!(format("1.5.0", &compat), Some(1));
        assert_eq!(format("2.1.0", &compat), Some(2));
        assert_eq!(format("bad", &compat), None);
        let mut facts = json!({"machine":"i386","productName":"Momo","productVersion":"1.5.0-rc.1","fixedVersion":"1.5.0"});
        let manifest = windows_manifest(&facts);
        assert_eq!(manifest["version"], "1.5.0-rc.1");
        assert_eq!(manifest["archs"], json!(["x64"]));
        facts["fixedVersion"] = "1.4.0".into();
        assert!(windows_manifest(&facts)["version"].is_null());
    }
}
