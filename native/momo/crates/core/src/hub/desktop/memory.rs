//! Memory's wiring pass and the sync clock share the paired links' owner. Both
//! service readiness and a newly online link trigger a catch-up.
use super::*;
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Default)]
pub(super) struct State {
    ready: AtomicBool,
    hosts: Mutex<HashSet<String>>,
}

/// This process owns the authenticated loopback child. A dead child is revived on
/// next demand. Never project its bearer token into a page event or CLI argument.
pub(crate) async fn memory_launch(cwd: &str) -> (Vec<String>, Value) {
    let svc = ACTIVE.relock().as_ref().map(|d| d.services.clone());
    let Some(svc) = svc.filter(|svc| !svc.scope.cancelled()) else {
        return (Vec::new(), json!({}));
    };
    let mut env = json!({"MOMO_MEMORY":svc.profile.join("ai-memory/recall.json")});
    let Some(owner) = crate::aimemory::service::current_service() else {
        return (Vec::new(), env);
    };
    let flags = owner.extension_args(Some(cwd)).await.unwrap_or_default();
    if !flags.is_empty()
        && let Ok(binding) = svc.mcp().await
        && let (Some(port), Some(secret)) = (binding["port"].as_u64(), binding["secret"].as_str())
    {
        env["MOMO_MCP_HUB"] = json!(format!("http://127.0.0.1:{port}"));
        env["MOMO_MCP_AUTH"] = json!(format!("Bearer {secret}"));
    }
    (flags, env)
}

impl Services {
    async fn mcp(&self) -> R<Value> {
        let params = json!({"memoryStateFile":self.profile.join("ai-memory/recall.json")});
        tokio::select! {
            biased;
            _=self.scope.on_cancel()=>Err(Fault::cancelled()),
            result=tokio::time::timeout(std::time::Duration::from_secs(10),self.call("mcpHub.env",params))=>result.map_err(|_|Fault::cancelled())?,
        }
    }

    fn sync_params(&self) -> Value {
        let mut params =
            json!({"sync":1,"stateFile":self.profile.join("ai-memory/sync.json"),"started":true});
        // Any first call, including a link coming online, can create the sync timer.
        if self.opts["isolated"] == true
            && let Some(ms) = timing("MOMO_TEST_MEMORY_SYNC_MS")
        {
            params["intervalMs"] = json!(ms);
        }
        params
    }

    pub(super) async fn open_memory(self: &Arc<Self>, id: &str) -> R<()> {
        let svc = self.clone();
        tokio::spawn(async move {
            let _ = svc.mcp().await;
        });
        let root = self.profile.join("ai-memory");
        let opts = &self.opts;
        let bridge = Path::new(opts["bridgeDir"].as_str().unwrap_or_default());
        let agent = Path::new(opts["agentDir"].as_str().unwrap_or_default());
        let prefs = self.profile.join("prefs.json");
        let cwd = std::env::temp_dir().join("momo-memory-upkeep");
        let model = |on: &str| json!({"args":["-e",bridge.join("credit-spend-run.ts")],"env":{"MOMO_CREDIT_SPEND":on}});
        let desktop_model = json!({"prefsFile":prefs,"allow":model("1"),"deny":model("0")});
        let stock = crate::stock::desktop().map(|(host, _)| host);
        let quality = json!({"care":"desktop-care","upkeep":"desktop-upkeep","recallTermsFile":root.join("recall-terms.json"),
            "careSettings":{"service":"desktop-care","locale":opts["locale"],"stockHost":stock,
            "stateFile":root.join("care.json"),"version":opts["appVersion"],"origin":id,
            "sessionsDir":agent.join("sessions"),"judge":{"hostFile":bridge.join("memory-judge-host.ts"),"cwd":cwd},"desktopModel":desktop_model},
            "upkeepSettings":{"service":"desktop-upkeep","locale":opts["locale"],"stockHost":stock,
            "stateFile":root.join("upkeep.json"),"modelCwd":cwd,"desktopModel":desktop_model}});
        #[cfg(target_os = "macos")]
        let uid = momo_base::sys::own_uid();
        #[cfg(not(target_os = "macos"))]
        let uid = 0;
        let source: Value =
            serde_json::from_str(include_str!("../../../../../../memory/momo.json"))
                .expect("memory version");
        let signing: Value = serde_json::from_str(include_str!(
            "../../../../../../../scripts/mac-signing.json"
        ))
        .expect("mac signing");
        let requirement = format!(
            "identifier \"ai-memory\" and certificate root = H\"{}\"",
            signing["certificateSha1"]
                .as_str()
                .expect("signing identity")
        );
        let launcher: Value = if cfg!(windows) {
            serde_json::from_str(include_str!(
                "../../../../services/src/aimemory/service/isolated.json"
            ))
            .expect("memory launcher")
        } else {
            Value::Null
        };
        let deps = json!({"desktop":{"prefsFile":prefs,"agentDir":agent,"isolatedLauncher":launcher["launcher"]},
            "platform":opts["platform"],"arch":opts["arch"],"automatic":opts["memoryAutomatic"] == true,
            "private":momo_base::private_profile::home().is_some(),
            "toolsDir":opts["toolsDir"],"bundledDir":opts["memoryBundle"],"binaryOverride":opts["memoryBinary"],
            "noService":std::env::var("MOMO_AI_MEMORY_NO_SERVICE").as_deref()==Ok("1"),
            "home":std::env::home_dir().unwrap_or_default(),"rootDir":root.join("omp-ext"),"recallFile":root.join("recall.json"),
            "uid":uid,"unitAsks":false,"testUnitPidFile":std::env::var("MOMO_AI_MEMORY_UNIT_PIDFILE").ok().filter(|s|!s.is_empty()),"codeRequirementAsks":false,"bunCheck":false,"beforeStart":false,
            "pollMs":60_000,"healthWaitMs":30_000,"retryDelaysMs":crate::pool::retry_delays_ms(),"stepMaxMs":1_800_000,"manual":false,
            "builds":{"binaries":{"darwin-arm64":"ai-memory","win32-x64":"ai-memory.exe"},"manifest":"ai-memory.build.json",
            "version":source["version"],"macStageKey":"current","requirement":requirement},
            "hubEntry":{"type":"http","url":"${MOMO_MCP_HUB}/memory","headers":{"Authorization":"${MOMO_MCP_AUTH}"}}});
        self.call(
            "aimemory.service.open",
            json!({"service":"desktop","deps":deps,"quality":quality}),
        )
        .await?;
        self.call("memsync.start", self.sync_params()).await?;
        let service = crate::aimemory::service::current_service()
            .ok_or_else(|| Fault::new("memory_closed", "Memory did not open"))?;
        let scope = self.scope.clone();
        tokio::spawn(async move {
            tokio::select! { _=scope.on_cancel()=>{}, _=service.start()=>{} }
        });
        Ok(())
    }
    pub(super) async fn redact(&self, data: &Value) -> R<Value> {
        let texts: Vec<&str> =
            serde::Deserialize::deserialize(&data["texts"]).map_err(Fault::invalid_params)?;
        Ok(json!(crate::diagnostics::redact(&texts).await?))
    }
    pub(super) fn memory_state(self: &Arc<Self>, pending: &mut JoinSet<()>, data: Value) {
        let ready = data["state"]["phase"] == "ready";
        broadcast("ai-memory:state", data["state"].clone());
        if !self.memory.ready.swap(ready, Ordering::AcqRel) && ready {
            let svc = self.clone();
            pending.spawn(async move {
                let _ = svc.call("memsync.syncAll", svc.sync_params()).await;
            });
        }
    }
    pub(super) fn devices_state(self: &Arc<Self>, pending: &mut JoinSet<()>) {
        let Some((_, hosts)) = crate::remote::devices::online_hosts(&self.events, &self.profile)
        else {
            return;
        };
        let hosts: HashSet<_> = hosts.into_iter().collect();
        let mut previous = self.memory.hosts.relock();
        for host in hosts.difference(&previous) {
            let svc = self.clone();
            let mut params = self.sync_params();
            params["host"] = json!(host);
            pending.spawn(async move {
                let _ = svc.call("memsync.hostOnline", params).await;
            });
            pending.spawn(crate::pool::peer::readopt(host.clone()));
        }
        *previous = hosts;
    }
}
