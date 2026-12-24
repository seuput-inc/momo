//! What this computer's settings and its windows tell the sessions that are already open (was the per-tab
//! `sync…`/`setShown` of `src/main/sidecar.ts`).
//!
//! - A setting an omp gets at spawn (`desktop_launch::session_env`) goes to every open local omp's bridge when it
//!   changes (`changed`, from the prefs store's own notice, so a page, a CLI action and a paired computer all count),
//!   and all of them again when a bridge connects, for a change made while that omp was starting.
//! - Whether anybody shows the tab goes as `next_prompt_shown`: a tab nobody sees makes no prompt suggestion.
//! - A chat on another backend has no bridge. Its lane takes the suggestion commands itself and the conversation
//!   language and profile as finished sections (`standing_sections_set`, `sidecar/person_rules.rs`).
//!
//! A paired host's tab and a hosted view follow the computer that runs them. A tab this computer runs for a paired one
//! (`peer::HOST`) follows this computer's settings, while `peer.rs` tells it who shows it.

use std::time::Duration;

use futures_util::future::join_all;
use serde_json::{Value, json};

use super::peer::HOST;
use super::state::{Ctx, Entry};
use crate::accounts::RotationStrategy;
use crate::sidecar::{self, LocalCommand, LocalLane};

/// A bridge that takes longer gets everything again at its next connect.
const TIMEOUT: Duration = Duration::from_secs(10);

const STREAM_METADATA: &str = "stream_metadata.start";

/// The settings an open omp follows, by pref key.
const KEYS: &[&str] = &[
    "replyLanguage",
    "userProfile",
    "nextPromptSuggestions",
    "autoTitle",
    "judgeAssist",
    "creditSpend",
    "defaultBrowser",
    "accountRotation",
];

/// The bridge request that carries the setting `key` is part of.
fn bridge_request(
    prefs: &Value,
    key: &str,
    title_suppressed: bool,
) -> Option<(&'static str, Value)> {
    Some(match key {
        "replyLanguage" => (
            "reply_language_set",
            json!({"language": sidecar::reply_language(prefs)}),
        ),
        "userProfile" => ("user_profile_set", sidecar::user_profile(prefs)),
        "nextPromptSuggestions" | "nextPromptInline" => ("next_prompt_set", suggestions(prefs)),
        "autoTitle" | "autoTitleEvolve" => (
            "auto_title_set",
            json!({"enabled": prefs["autoTitle"] != false, "evolve": prefs["autoTitleEvolve"] != false,
                "suppressed": title_suppressed}),
        ),
        "judgeAssist" => (
            "judge_assist_set",
            json!({"enabled": prefs["judgeAssist"] != false}),
        ),
        "creditSpend" => (
            "credit_spend_set",
            json!({"enabled": prefs["creditSpend"] == true}),
        ),
        "defaultBrowser" => (
            "default_browser_set",
            json!({"browser": sidecar::agent_browser(prefs.get("defaultBrowser"))}),
        ),
        // A change goes out with the orchestration's (`rotation.rs`); here it only catches up a new bridge.
        "accountRotation" => (
            super::rotation::METHOD,
            json!({"mode": RotationStrategy::from_pref(prefs.get("accountRotation")).as_str()}),
        ),
        _ => return None,
    })
}

fn suggestions(prefs: &Value) -> Value {
    json!({"suggestions": prefs["nextPromptSuggestions"] != false, "inline": prefs["nextPromptInline"] != false})
}

/// The lane command that carries the setting `key` to a chat on another backend, which reads the others itself.
fn lane_command(prefs: &Value, key: &str) -> Option<Value> {
    let (kind, mut command) = match key {
        "replyLanguage" | "userProfile" => (
            momo_base::control::STANDING_SECTIONS,
            sidecar::person_sections(prefs),
        ),
        "nextPromptSuggestions" | "nextPromptInline" => ("next_prompt_set", suggestions(prefs)),
        _ => return None,
    };
    command["type"] = json!(kind);
    Some(command)
}

/// Whether anybody has the tab on screen: a window, a paired phone's page or a paired computer's view.
fn shown(entry: &Entry) -> bool {
    entry.full.is_some() || !entry.device_views.is_empty()
}

struct Open {
    lane: LocalLane,
    omp: bool,
    /// None for a tab `peer.rs` reports itself.
    shown: Option<bool>,
}

fn open(entry: &Entry) -> Option<Open> {
    (entry.device.is_none() && !entry.hosted_view).then_some(())?;
    Some(Open {
        lane: entry.local_lane.clone()?,
        omp: entry
            .backend
            .as_ref()
            .is_none_or(|backend| backend.kind() == crate::agent::BackendKind::Omp),
        shown: (entry.win_id != HOST).then(|| shown(entry)),
    })
}

/// Fire and forget: an omp without the feature refuses and stays stock, and one without a bridge yet hears it when the
/// bridge connects.
async fn tell(lane: &LocalLane, method: &str, params: &Value) {
    let _ = lane.bridge(method, params, TIMEOUT).await;
}

/// The adapter's own dispatcher, as a page's command reaches it: the lane's host commands are a closed list.
async fn command(lane: &LocalLane, command: Value) {
    if let Ok(target) = lane.turn_target().await {
        let _ = target
            .adapter_command(LocalCommand::internal(command), TIMEOUT)
            .await;
    }
}

async fn send(tab: &Open, prefs: Value, keys: Vec<String>) {
    if tab.omp {
        // Stock's own switch for automatic titles, as the spawn read it from the person's shell.
        let suppressed = keys.iter().any(|key| key.starts_with("autoTitle"))
            && momo_base::run::spawn_env_base()
                .await
                .get("PI_NO_TITLE")
                .is_some_and(|value| !value.is_empty() && value != "0");
        // Queued together, so a prompt sent next finds them all ahead of it.
        join_all(
            keys.iter()
                .filter_map(|key| bridge_request(&prefs, key, suppressed))
                .map(|(method, params)| {
                    let lane = &tab.lane;
                    async move { tell(lane, method, &params).await }
                }),
        )
        .await;
    } else {
        join_all(
            keys.iter()
                .filter_map(|key| lane_command(&prefs, key))
                .map(|request| command(&tab.lane, request)),
        )
        .await;
    }
}

async fn send_shown(tab: &Open) {
    let Some(shown) = tab.shown else { return };
    if tab.omp {
        tell(&tab.lane, "next_prompt_shown", &json!({"shown": shown})).await;
    } else {
        command(&tab.lane, json!({"type":"next_prompt_shown","shown":shown})).await;
    }
}

fn read(ctx: &Ctx) -> Option<Value> {
    let file = ctx.with(|pool| {
        pool.desktop.as_ref()?.inputs["prefs"]
            .as_str()
            .map(str::to_owned)
    })?;
    crate::prefs::store(&file).ok().map(Value::Object)
}

/// The prefs store changed `key`.
pub(super) fn changed(ctx: &Ctx, file: &str, key: &str) {
    // Its own writer already told every lane.
    if key == "accountRotation" || bridge_request(&Value::Null, key, false).is_none() {
        return;
    }
    let Some(prefs) = read(ctx) else { return };
    let tabs = ctx.with(|pool| {
        let ours = pool
            .desktop
            .as_ref()
            .is_some_and(|desktop| desktop.inputs["prefs"] == file);
        if !ours {
            return Vec::new();
        }
        pool.entries.iter().filter_map(open).collect::<Vec<_>>()
    });
    for tab in tabs {
        let (prefs, key) = (prefs.clone(), key.to_owned());
        super::spawn(async move { send(&tab, prefs, vec![key]).await });
    }
}

/// The tab's omp bridge connected, or its chat on another backend is ready: everything, once. An omp also starts to
/// report what its own frames leave out, the token rate and how its `read` calls group (`stream-metadata.ts`).
pub(super) fn connected(ctx: &Ctx, tab: &str, omp: bool) {
    let Some(prefs) = read(ctx) else { return };
    let Some(tab) = ctx
        .with(|pool| pool.entry(tab).and_then(open))
        .filter(|tab| tab.omp == omp)
    else {
        return;
    };
    let keys = KEYS
        .iter()
        // One command carries both of a lane's sections.
        .filter(|key| omp || **key != "userProfile")
        .map(|key| (*key).to_owned())
        .collect();
    super::spawn(async move {
        tokio::join!(send_shown(&tab), send(&tab, prefs, keys), async {
            if tab.omp {
                tell(&tab.lane, STREAM_METADATA, &json!({})).await;
            }
        });
    });
}

/// The first viewer came or the last one left.
pub(super) fn shown_changed(ctx: &Ctx, tab: &str) {
    let Some(tab) = ctx.with(|pool| {
        pool.desktop.as_ref()?;
        pool.entry(tab).and_then(open)
    }) else {
        return;
    };
    super::spawn(async move { send_shown(&tab).await });
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::mpsc::UnboundedReceiver;

    const WAIT: Duration = Duration::from_secs(20);

    fn desktop(prefs: &Value) -> (tempfile::TempDir, Ctx, String) {
        let (profile, ctx) = super::super::desktop_resume::test_desktop();
        let file = profile.path().join("prefs.json");
        std::fs::write(&file, prefs.to_string()).unwrap();
        ctx.with(|pool| {
            pool.desktop.as_mut().unwrap().inputs = json!({"prefs": file});
        });
        let file = file.to_string_lossy().into_owned();
        (profile, ctx, file)
    }

    /// The next request a lane got, driving this thread's hub tasks until it comes.
    async fn next<T>(requests: &mut UnboundedReceiver<T>) -> T {
        tokio::time::timeout(WAIT, async {
            loop {
                crate::hub::run_here();
                tokio::select! {
                    biased;
                    sent = requests.recv() => return sent.unwrap(),
                    () = tokio::time::sleep(Duration::from_millis(1)) => {}
                }
            }
        })
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn an_open_omp_hears_a_changed_setting_and_whether_it_is_shown() {
        let (_profile, ctx, file) = desktop(&json!({
            "replyLanguage":"Korean","userProfile":{"name":"Fixture","experience":"junior"},
            "autoTitleEvolve":false,"judgeAssist":false,"creditSpend":true,
            "defaultBrowser":"chromium:brave","accountRotation":"drain",
        }));
        let name = "session-prefs-omp";
        let (_task, mut calls) = sidecar::register_test_bridge_lane(name);
        ctx.name_lane("held", Some(name.into()));
        while calls.try_recv().is_ok() {}

        changed(&ctx, &file, "replyLanguage");
        assert_eq!(
            next(&mut calls).await,
            ("reply_language_set".into(), json!({"language":"Korean"}))
        );
        changed(&ctx, &file, "nextPromptInline");
        assert_eq!(
            next(&mut calls).await,
            (
                "next_prompt_set".into(),
                json!({"suggestions":true,"inline":true})
            )
        );
        changed(&ctx, &file, "defaultBrowser");
        assert_eq!(
            next(&mut calls).await,
            (
                "default_browser_set".into(),
                json!({"browser":{"kind":"unavailable","name":"Brave"}})
            )
        );
        // Another profile's file, a setting no session follows, and one its own writer sends.
        changed(&ctx, "/elsewhere/prefs.json", "replyLanguage");
        changed(&ctx, &file, "sidebarWidth");
        changed(&ctx, &file, "accountRotation");

        ctx.with(|pool| pool.entry_mut("held").unwrap().full = Some(vec![6]));
        shown_changed(&ctx, "held");
        assert_eq!(
            next(&mut calls).await,
            ("next_prompt_shown".into(), json!({"shown":true}))
        );
        // A phone's page alone still counts as a viewer.
        ctx.with(|pool| pool.entry_mut("held").unwrap().full = None);
        ctx.device_view_added("held", 4).await.unwrap();
        assert_eq!(next(&mut calls).await.1, json!({"shown":true}));
        ctx.device_view_left("held", 4).await.unwrap();
        assert_eq!(next(&mut calls).await.1, json!({"shown":false}));

        connected(&ctx, "held", true);
        let mut sent = std::collections::BTreeMap::new();
        // Each setting, whether it is shown, and the start of its stream metadata.
        for _ in 0..KEYS.len() + 2 {
            let (method, params) = next(&mut calls).await;
            assert!(
                sent.insert(method.clone(), params).is_none(),
                "{method} twice"
            );
        }
        // Whether titles are suppressed is this shell's `PI_NO_TITLE`.
        let suppressed = sent["auto_title_set"]["suppressed"].clone();
        assert!(suppressed.is_boolean());
        // Each payload as its bridge method takes it (`resources/gui-bridge`): any other shape is refused there.
        assert_eq!(
            json!(sent),
            json!({
                "next_prompt_shown": {"shown":false},
                "stream_metadata.start": {},
                "reply_language_set": {"language":"Korean"},
                "user_profile_set": {"name":"Fixture","experience":"junior"},
                "next_prompt_set": {"suggestions":true,"inline":true},
                "auto_title_set": {"enabled":true,"evolve":false,"suppressed":suppressed},
                "judge_assist_set": {"enabled":false},
                "credit_spend_set": {"enabled":true},
                "default_browser_set": {"browser":{"kind":"unavailable","name":"Brave"}},
                "account_rotation_set": {"mode":"drain"},
            })
        );
        assert!(calls.try_recv().is_err());
        sidecar::unregister_test_lane(name);
    }

    #[tokio::test]
    async fn a_chat_on_another_backend_takes_the_finished_sections() {
        let (_profile, ctx, file) = desktop(
            &json!({"replyLanguage":"Korean","nextPromptSuggestions":false,"userProfile":{"name":"Fixture"}}),
        );
        let name = "session-prefs-cli";
        let mut commands = sidecar::register_test_command_lane_with_state(
            name,
            Some(json!({"backend":{"kind":"provider_cli"}})),
        );
        ctx.with(|pool| {
            let entry = pool.entry_mut("held").unwrap();
            entry.backend = Some(crate::agent::BackendId::ProviderCli(
                crate::agent::ProviderCliKind::Codex,
            ));
        });
        ctx.name_lane("held", Some(name.into()));

        changed(&ctx, &file, "userProfile");
        let sections = next(&mut commands).await;
        assert_eq!(sections["type"], momo_base::control::STANDING_SECTIONS);
        assert!(
            sections["replyLanguage"]
                .as_str()
                .is_some_and(|text| text.contains("Korean"))
        );
        assert!(
            sections["userProfile"]
                .as_str()
                .is_some_and(|text| text.contains("Fixture"))
        );
        changed(&ctx, &file, "nextPromptInline");
        let suggestions = next(&mut commands).await;
        assert_eq!(suggestions["type"], "next_prompt_set");
        assert_eq!(suggestions["suggestions"], false);
        // Its bridge settings have nobody to go to.
        changed(&ctx, &file, "creditSpend");
        connected(&ctx, "held", true);
        shown_changed(&ctx, "held");
        let shown = next(&mut commands).await;
        assert_eq!(shown["type"], "next_prompt_shown");
        assert_eq!(shown["shown"], false);
        assert!(commands.try_recv().is_err());
        sidecar::unregister_test_lane(name);
    }
}
