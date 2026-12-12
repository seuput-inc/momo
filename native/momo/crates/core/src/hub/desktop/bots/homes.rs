//! Only the bridge of a live, peer-owned lane can provide a bot's home.
//! Never trust the tab.open path to identify the journal that receives mail.
use super::*;
use crate::sidecar::LocalLane;
use std::time::Duration;

const OBSERVE: &str = "agent_control.bot_home_observation";
const RETRY: Duration = Duration::from_millis(250);

pub(crate) fn observe(peer: &str, lane: LocalLane, scope: Scope) {
    let Some(svc) = active() else { return };
    let Some(control) = svc.control() else { return };
    let peer = peer.to_owned();
    let inspect = move |method: &'static str, params: Value| {
        let lane = lane.clone();
        async move {
            let result = lane
                .bridge(method, &params, Duration::from_secs(15))
                .await?;
            result
                .map(|raw| serde_json::from_str(raw.get()).map_err(Fault::internal))
                .unwrap_or(Ok(Value::Null))
        }
    };
    tokio::spawn(async move {
        let follow = async {
            loop {
                let changed = svc.bots.homes_changed.notified();
                let retry = match svc
                    .bots
                    .visit(&control, &svc.profile, &peer, &inspect)
                    .await
                {
                    Ok(delay) => delay,
                    Err(error) if error.message.contains("Unknown bridge method:") => break,
                    Err(error) if error.code == "bridge_disconnected" => Some(RETRY),
                    Err(_) => Some(Duration::from_secs(30)),
                };
                tokio::select! {
                    () = changed => {},
                    () = tokio::time::sleep(retry.unwrap_or_default()), if retry.is_some() => {},
                }
            }
        };
        tokio::select! {
            biased;
            () = scope.on_cancel() => {},
            () = svc.scope.on_cancel() => {},
            () = follow => {},
        }
    });
}

/// Serialize the first materialization per creator and folder. Cancellation
/// of a detached tab releases the claim even while its bridge was busy.
struct Claim<'a>(&'a State, (String, String));

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        self.0.claims.relock().remove(&self.1);
    }
}

impl State {
    pub(super) async fn visit<F: Future<Output = R<Value>>>(
        &self,
        control: &AgentControl,
        profile: &Path,
        peer: &str,
        inspect: &impl Fn(&'static str, Value) -> F,
    ) -> R<Option<Duration>> {
        let identity = inspect(OBSERVE, json!({})).await?;
        let Some(cwd) = identity["cwd"].as_str() else {
            return Ok(None);
        };
        let mut home = identity.clone();
        home["device"] = json!(peer);
        let Ok(seen) = serde_json::from_value(home) else {
            return Ok(None);
        };
        if !control.peer_home_candidate(&seen) {
            return Ok(None);
        }
        let claim = (peer.to_owned(), cwd.to_owned());
        if !self.claims.relock().insert(claim.clone()) {
            return Ok(Some(RETRY));
        }
        let _claim = Claim(self, claim);
        inspect("agent_control.bot_home_persist", identity.clone()).await?;
        let intent = control
            .observe_peer_home(&seen)
            .map_err(|e| service::fault_of(&e))?;
        if intent.is_null() {
            return Ok(None);
        }
        let mut context = intent["context"].clone();
        context["expectedHome"] = identity.clone();
        inspect("agent_control.bot", context).await?;
        let mail = &intent["mail"];
        let Some(id) = mail["id"].as_str() else {
            return Ok(None);
        };
        let current = inspect(OBSERVE, json!({"id":id})).await?;
        if ["cwd", "sessionId", "sessionPath"]
            .iter()
            .any(|key| current[*key] != identity[*key])
            || !current["journaled"].is_boolean()
            || !current["queued"].is_boolean()
        {
            return Err(Fault::new(
                "session_changed",
                "The bot's home chat changed before delivery.",
            ));
        }
        if current["journaled"] == true {
            control
                .settle_peer_home(&seen, id, true, false)
                .map_err(|e| service::fault_of(&e))?;
            return Ok(None);
        }
        if current["queued"] == true {
            return Ok(Some(Duration::from_secs(5)));
        }
        let hash = momo_base::sha256_hex(
            json!([identity["sessionPath"], identity["sessionId"], id])
                .to_string()
                .as_bytes(),
        );
        if let Err(error) = reserve(profile, peer, &format!("mail:{hash}"), true) {
            if error.code != "remote_limit_reached" {
                return Err(error);
            }
            control
                .settle_peer_home(&seen, id, false, true)
                .map_err(|e| service::fault_of(&e))?;
            return Ok(Some(Duration::from_secs(60)));
        }
        let mut expected = identity.clone();
        expected["botId"] = intent["context"]["bot"]["id"].clone();
        inspect("agent_control.mail", json!({
            "content":mail["content"],"triggerTurn":true,
            "details":{"id":id,"from":"momo","fromTitle":"Momo","kind":"question","text":mail["text"],
                "peerBotHome":expected,"quotaRecipient":{"sessionPath":identity["sessionPath"],"sessionId":identity["sessionId"]}}
        })).await?;
        // An accepted send can be queued. Settle only from the next observation.
        Ok(Some(RETRY))
    }
}
