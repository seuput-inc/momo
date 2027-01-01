//! `momo_app` against what the TypeScript said before it moved: tables captured from `app-catalog.ts`,
//! `app-channels.ts`, `app-settings.ts`, `app-guard.ts`, `app-schema.ts` and `app-control.ts` (`captured/*.json`:
//! every action's metadata and describers, the settings and channel tables, `list` over many filters, `validateArgs`
//! over many shapes, the guard's tiers), replayed here, and the control's decisions over a stand-in for the app.
//! The actions' own texts are held by `app-control.test.ts`, which runs against the real core.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use serde_json::{Map, Value, json};

use super::catalog::{PANEL_TABS, SETTINGS_SECTIONS, VIEW_SHEETS, shipped};
use super::channels::{CHANNELS, Risk};
use super::control::{AppControl, Registry, is_refusal};
use super::guard::{
    Tier, omp_setting_tier, pref_tier, rpc_tier, setting_tier, setting_value_problem,
};
use super::ports::{AppPorts, PortPorts, RpcResponse, SidebarView};
use super::schema::validate_args;
use super::settings::{
    Decision, Kind, Manage, ROW_NOT_WRITTEN, SETTINGS, host_pref, setting_action_id,
};
use crate::ports::PortError;

fn captured(text: &str) -> Value {
    expand(serde_json::from_str(text).expect("captured table"))
}

/// A long run of one character is stored as `{"$rep": [char, count]}`.
fn expand(value: Value) -> Value {
    match value {
        Value::Object(map) if map.len() == 1 && map.contains_key("$rep") => {
            let parts = map["$rep"].as_array().expect("rep");
            Value::String(
                parts[0]
                    .as_str()
                    .unwrap()
                    .repeat(parts[1].as_u64().unwrap() as usize),
            )
        }
        Value::Object(map) => Value::Object(
            map.into_iter()
                .map(|(key, value)| (key, expand(value)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.into_iter().map(expand).collect()),
        other => other,
    }
}

fn is_undefined(value: &Value) -> bool {
    value.get("$undefined") == Some(&Value::Bool(true))
}

/// `undefined` is stored as `{"$undefined": true}`.
fn optional(value: &Value) -> Option<&Value> {
    (!is_undefined(value)).then_some(value)
}

fn meta() -> Value {
    captured(include_str!("captured/meta.json"))
}

fn tier_name(text: &str) -> Tier {
    match text {
        "read" => Tier::Read,
        "change" => Tier::Change,
        "sensitive" => Tier::Sensitive,
        _ => Tier::Never,
    }
}

#[test]
fn every_action_is_what_the_typescript_listed() {
    let expected = meta();
    let registry = shipped::<PortPorts>();
    let listed = expected["actions"].as_array().unwrap();
    assert_eq!(registry.actions().len(), listed.len());
    let when_samples = [
        json!({}),
        json!({"enabled": true}),
        json!({"enabled": false}),
        json!({"enabled": "yes"}),
    ];
    for (action, want) in registry.actions().iter().zip(listed) {
        let id = want["id"].as_str().unwrap();
        assert_eq!(action.id, id);
        assert_eq!(action.area, want["area"].as_str().unwrap(), "{id}");
        assert_eq!(
            action.description,
            want["description"].as_str().unwrap(),
            "{id}"
        );
        assert_eq!(
            serde_json::to_string(&action.args).unwrap(),
            serde_json::to_string(&want["args"]).unwrap(),
            "{id}"
        );
        assert_eq!(action.tier.as_str(), want["tier"].as_str().unwrap(), "{id}");
        assert_eq!(action.never_reason, want["neverReason"].as_str(), "{id}");
        assert_eq!(action.full_only, want["fullOnly"].as_str(), "{id}");
        assert_eq!(
            action.run.is_some(),
            want["hasRun"].as_bool().unwrap(),
            "{id}"
        );
        match (action.manage, want.get("manage")) {
            (None, None) => {}
            (Some(Manage::Lifts(reason)), Some(rule)) => {
                assert_eq!(Some(reason), rule["lifts"].as_str(), "{id}")
            }
            (Some(Manage::Always { reason, when }), Some(rule)) => {
                assert_eq!(Some(reason), rule["always"].as_str(), "{id}");
                match (when, rule.get("when")) {
                    (None, None) => {}
                    (Some(when), Some(samples)) => {
                        for (sample, want) in when_samples.iter().zip(samples.as_array().unwrap()) {
                            assert_eq!(
                                &Value::Bool(when(sample.as_object().unwrap())),
                                want,
                                "{id} {sample}"
                            );
                        }
                    }
                    _ => panic!("{id}: the `when` of its manage rule differs"),
                }
            }
            _ => panic!("{id}: manage rule differs"),
        }
        match (action.describe, want.get("describe")) {
            (None, None) => {}
            (Some(describe), Some(samples)) => {
                for sample in samples.as_array().unwrap() {
                    let args = sample["args"].as_object().unwrap();
                    assert_eq!(
                        describe(args),
                        sample["text"].as_str().unwrap(),
                        "{id} {}",
                        sample["args"]
                    );
                }
            }
            _ => panic!("{id}: describer differs"),
        }
    }
}

#[test]
fn the_settings_rows_and_the_rows_not_written_are_the_typescript_tables() {
    let expected = meta();
    let rows = expected["settings"].as_array().unwrap();
    assert_eq!(SETTINGS.len(), rows.len());
    for (row, want) in SETTINGS.iter().zip(rows) {
        let id = want["id"].as_str().unwrap();
        assert_eq!(row.id, id);
        assert_eq!(row.area, want["area"].as_str().unwrap(), "{id}");
        assert_eq!(row.en, want["en"].as_str().unwrap(), "{id}");
        assert_eq!(row.ko, want["ko"].as_str().unwrap(), "{id}");
        assert_eq!(row.tier.as_str(), want["tier"].as_str().unwrap(), "{id}");
        assert_eq!(
            serde_json::to_string(&row.schema).unwrap(),
            serde_json::to_string(&want["schema"]).unwrap(),
            "{id}"
        );
        match row.kind {
            Kind::Pref {
                key,
                redact,
                mirror_theme,
            } => {
                assert_eq!(want["kind"], "pref");
                assert_eq!(Some(key), want["key"].as_str(), "{id}");
                assert_eq!(redact, want["redact"].as_bool().unwrap_or(false), "{id}");
                assert_eq!(mirror_theme, want.get("mirror").is_some(), "{id}");
            }
            Kind::Stock { path } => {
                assert_eq!(want["kind"], "stock");
                assert_eq!(Some(path), want["path"].as_str(), "{id}");
            }
        }
        let rule = want.get("manage");
        match row.manage {
            None => assert!(rule.is_none(), "{id}"),
            Some(Manage::Always { reason, .. }) => {
                assert_eq!(Some(reason), rule.unwrap()["always"].as_str(), "{id}")
            }
            Some(Manage::Lifts(reason)) => {
                assert_eq!(Some(reason), rule.unwrap()["lifts"].as_str(), "{id}")
            }
        }
    }
    // The mirrored key of a theme, over the names the TypeScript was asked.
    let theme = SETTINGS.iter().find(|row| row.id == "theme").unwrap();
    for (name, want) in expected["themeMirror"][0]["mirror"]["theme"]
        .as_object()
        .unwrap()
    {
        assert_eq!(&theme.mirrored(&json!(name)), want, "{name}");
    }
    let skipped = expected["rowNotWritten"].as_object().unwrap();
    assert_eq!(ROW_NOT_WRITTEN.len(), skipped.len());
    for ((id, decision), (want_id, want)) in ROW_NOT_WRITTEN.iter().zip(skipped) {
        assert_eq!(id, want_id);
        match decision {
            Decision::Covered(action) => {
                assert_eq!(Some(*action), want["covered"].as_str(), "{id}")
            }
            Decision::Never(reason) => assert_eq!(Some(*reason), want["never"].as_str(), "{id}"),
        }
    }
    for (key, want) in expected["hostPrefs"].as_object().unwrap() {
        let host = host_pref(key).expect(key);
        assert_eq!(Some(host.get), want["get"].as_str());
        assert_eq!(Some(host.set), want["set"].as_str());
        assert_eq!(host.field, "mode");
    }
    assert!(host_pref("themeName").is_none());
}

#[test]
fn the_lists_and_the_channel_table_are_the_typescript_tables() {
    let expected = meta();
    let names = |value: &Value| -> Vec<String> {
        value
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item.as_str().unwrap().to_string())
            .collect()
    };
    assert_eq!(PANEL_TABS.to_vec(), names(&expected["panelTabs"]));
    assert_eq!(VIEW_SHEETS.to_vec(), names(&expected["viewSheets"]));
    assert_eq!(
        SETTINGS_SECTIONS.to_vec(),
        names(&expected["settingsSections"])
    );
    let channels = expected["channels"].as_object().unwrap();
    assert_eq!(CHANNELS.len(), channels.len());
    let write: Vec<String> = SETTINGS
        .iter()
        .map(|row| setting_action_id(row.id))
        .collect();
    for ((name, risk), (want_name, want)) in CHANNELS.iter().zip(channels) {
        assert_eq!(name, want_name);
        match risk {
            Risk::Never(reason) => assert_eq!(Some(*reason), want["never"].as_str(), "{name}"),
            Risk::Tier(tier, actions) => {
                assert_eq!(tier.as_str(), want["tier"].as_str().unwrap(), "{name}");
                assert_eq!(
                    serde_json::to_value(actions).unwrap(),
                    want["actions"],
                    "{name}"
                );
            }
            Risk::SettingsWrite => {
                assert_eq!("change", want["tier"].as_str().unwrap());
                assert_eq!(
                    serde_json::to_value(&write).unwrap(),
                    want["actions"],
                    "{name}"
                );
            }
        }
    }
}

#[test]
fn the_guard_decides_as_the_typescript_did() {
    let guard = captured(include_str!("captured/guard.json"));
    for row in guard["prefTier"].as_array().unwrap() {
        let key = row["key"].as_str().unwrap();
        let full = row["full"].as_bool().unwrap();
        assert_eq!(
            pref_tier(key, full).as_str(),
            row["tier"].as_str().unwrap(),
            "pref {key:?} full={full}"
        );
    }
    for row in guard["settingTier"].as_array().unwrap() {
        let path = row["path"].as_str().unwrap();
        let full = row["full"].as_bool().unwrap();
        assert_eq!(
            setting_tier(path, full).as_str(),
            row["tier"].as_str().unwrap(),
            "setting {path:?} full={full}"
        );
    }
    let mut commands = 0;
    for row in guard["rpcTier"].as_array().unwrap() {
        // A command whose nested `type` was `undefined` has no spelling on the wire.
        if row["hasUndefined"] == true {
            continue;
        }
        commands += 1;
        let full = row["full"].as_bool().unwrap();
        assert_eq!(
            rpc_tier(&row["command"], full).as_str(),
            row["tier"].as_str().unwrap(),
            "{} full={full}",
            row["command"]
        );
    }
    assert!(commands > 80);
    for row in guard["ompSettingTier"].as_array().unwrap() {
        let path = row["path"].as_str().unwrap();
        let write = row["access"] == "write";
        let full = row["full"].as_bool().unwrap();
        assert_eq!(
            omp_setting_tier(path, optional(&row["entry"]), write, full).as_str(),
            row["tier"].as_str().unwrap(),
            "{path:?} {} {write} {full}",
            row["entry"]
        );
    }
    for row in guard["settingValueProblem"].as_array().unwrap() {
        assert_eq!(
            setting_value_problem(&row["entry"], &row["value"]).as_deref(),
            row["problem"].as_str(),
            "{} {}",
            row["entry"],
            row["value"]
        );
    }
}

#[test]
fn arguments_validate_as_the_typescript_validated_them() {
    let table = captured(include_str!("captured/validate.json"));
    let mut cases = 0;
    for group in table.as_array().unwrap() {
        for case in group["cases"].as_array().unwrap() {
            cases += 1;
            let got = validate_args(&group["schema"], optional(&case["raw"]));
            let want = &case["result"];
            match got {
                Ok(value) => {
                    assert_eq!(want["ok"], true, "{} on {}", group["schema"], case["raw"]);
                    assert_eq!(Value::Object(value), want["value"], "{}", group["schema"]);
                }
                Err(error) => {
                    assert_eq!(
                        want["ok"], false,
                        "{} on {}: {error}",
                        group["schema"], case["raw"]
                    );
                    assert_eq!(
                        Some(error.as_str()),
                        want["error"].as_str(),
                        "{} on {}",
                        group["schema"],
                        case["raw"]
                    );
                }
            }
        }
    }
    assert!(cases > 1000);
}

// ---- the control over a stand-in for the app -------------------------------------------------------------------

#[derive(Default)]
struct World {
    full: bool,
    manage: bool,
    approve: bool,
    prefs: Map<String, Value>,
    cards: Vec<String>,
    writes: Vec<(String, Value)>,
    invoked: Vec<(String, Vec<Value>)>,
    rpcs: Vec<Value>,
    delayed_login: bool,
    event_sent: Arc<tokio::sync::Notify>,
    events: Vec<Value>,
    notes: Vec<String>,
    device: Option<String>,
    answers: HashMap<String, Value>,
    /// `AppPorts.accounts` calls: the computer named, the channel, its arguments.
    accounts: Vec<(Option<String>, String, Vec<Value>)>,
}

#[derive(Clone)]
struct Fake(Arc<Mutex<World>>);

impl Fake {
    fn new() -> Fake {
        let world = World {
            approve: true,
            prefs: serde_json::from_value(json!({"themeName": "dark", "theme": "dark"})).unwrap(),
            ..World::default()
        };
        Fake(Arc::new(Mutex::new(world)))
    }

    fn world(&self) -> std::sync::MutexGuard<'_, World> {
        self.0.lock().unwrap()
    }
}

impl AppPorts for Fake {
    async fn refresh(&self) -> Result<(), PortError> {
        Ok(())
    }
    fn manage_enabled(&self) -> bool {
        self.world().manage
    }
    fn full_enabled(&self) -> bool {
        self.world().full
    }
    fn localize(&self, en: &str, _ko: &str) -> String {
        en.to_string()
    }
    fn sidebar_view(&self) -> SidebarView {
        SidebarView::default()
    }
    async fn get_pref(&self, key: &str) -> Result<Option<Value>, PortError> {
        Ok(self.world().prefs.get(key).cloned())
    }
    async fn device(&self, _caller: &str) -> Result<Option<String>, PortError> {
        Ok(self.world().device.clone())
    }
    async fn set_pref(&self, _caller: &str, key: &str, value: &Value) -> Result<(), PortError> {
        let mut world = self.world();
        world.prefs.insert(key.to_string(), value.clone());
        world.writes.push((key.to_string(), value.clone()));
        Ok(())
    }
    async fn rpc(&self, _caller: &str, command: &Value) -> Result<RpcResponse, PortError> {
        self.world().rpcs.push(command.clone());
        if command["type"] == "mcp_reauth" && self.world().delayed_login {
            tokio::time::sleep(std::time::Duration::from_secs(10)).await;
        }
        Ok(RpcResponse {
            success: true,
            data: Some(
                self.world()
                    .answers
                    .get(command["type"].as_str().unwrap())
                    .cloned()
                    .unwrap_or(json!({})),
            ),
            error: None,
        })
    }
    async fn rpc_on(
        &self,
        caller: &str,
        _device: &str,
        command: &Value,
    ) -> Result<RpcResponse, PortError> {
        self.rpc(caller, command).await
    }
    async fn invoke(
        &self,
        _caller: &str,
        channel: &str,
        args: &[Value],
    ) -> Result<Value, PortError> {
        let mut world = self.world();
        world.invoked.push((channel.to_string(), args.to_vec()));
        Ok(world.answers.get(channel).cloned().unwrap_or(json!([])))
    }
    async fn accounts(
        &self,
        _caller: &str,
        device: Option<&str>,
        channel: &str,
        args: &[Value],
    ) -> Result<Value, PortError> {
        let mut world = self.world();
        world
            .accounts
            .push((device.map(str::to_owned), channel.to_owned(), args.to_vec()));
        Ok(world.answers.get(channel).cloned().unwrap_or(Value::Null))
    }
    fn fire(&self, _caller: &str, channel: &str, args: &[Value]) {
        self.world()
            .invoked
            .push((channel.to_string(), args.to_vec()));
    }
    fn send(&self, _caller: &str, event: &Value) {
        self.world().events.push(event.clone());
        self.world().event_sent.notify_one();
    }
    async fn confirm(&self, _caller: &str, _title: &str, message: &str) -> Result<bool, PortError> {
        let mut world = self.world();
        world.cards.push(message.to_string());
        Ok(world.approve)
    }
    async fn note(&self, _caller: &str, text: &str) -> Result<(), PortError> {
        self.world().notes.push(text.to_string());
        Ok(())
    }
    async fn text(&self, key: &str, params: &[(&str, &str)]) -> Result<String, PortError> {
        Ok(match (key, params) {
            ("appChanged", [("what", what), ("value", value)]) => {
                format!("Agent changed: {what} → {value}")
            }
            _ => format!("{key} {params:?}"),
        })
    }
    async fn open_privacy_pane(&self, _pane: &str) -> Result<(), PortError> {
        Ok(())
    }
    async fn caller_title(&self, _caller: &str) -> Result<String, PortError> {
        Ok("Main".into())
    }
}

fn control(fake: &Fake) -> AppControl<Fake> {
    AppControl::new(fake.clone(), shipped())
}

async fn refused(control: &AppControl<Fake>, action: &str, args: Value) -> String {
    let fault = control
        .run("tab", Some(&json!(action)), Some(&args))
        .await
        .expect_err("a refusal");
    assert!(is_refusal(&fault), "{fault:?}");
    fault.message
}

#[tokio::test]
async fn a_change_is_journaled_toasted_and_undone() {
    let fake = Fake::new();
    let control = control(&fake);
    let said = control
        .run(
            "tab",
            Some(&json!("settings.theme")),
            Some(&json!({"value": "github-dark"})),
        )
        .await
        .unwrap();
    assert_eq!(said, "Theme is now github-dark.");
    {
        let world = fake.world();
        assert_eq!(world.prefs["themeName"], "github-dark");
        assert_eq!(world.prefs["theme"], "dark");
        assert_eq!(world.notes, ["Agent changed: Theme → github-dark"]);
        assert!(world.cards.is_empty());
        assert!(
            world
                .events
                .contains(&json!({"kind": "pref", "key": "themeName", "value": "github-dark"}))
        );
        assert!(world.events.contains(&json!({
            "kind": "toast",
            "message": "Agent changed: Theme → github-dark",
            "undo": {"kind": "pref", "key": "themeName", "value": "dark"}
        })));
    }
    let said = control
        .run("tab", Some(&json!("app.undo")), Some(&json!({})))
        .await
        .unwrap();
    assert_eq!(said, "Restored Theme to dark.");
    assert_eq!(fake.world().prefs["themeName"], "dark");
    assert_eq!(
        refused(&control, "app.undo", json!({})).await,
        "Nothing to undo: your last change had no previous value, or you made none."
    );
}

/// `settings.rotation` offers exactly the modes the stored preference takes (#780: it offered `even`, which the
/// preference writers refuse, and not `drain`).
#[tokio::test]
async fn the_rotation_row_offers_exactly_the_modes_its_preference_stores() {
    use crate::accounts::RotationStrategy;
    let row = SETTINGS.iter().find(|row| row.id == "rotation").unwrap();
    assert_eq!(row.pref_key(), Some("accountRotation"));
    let offered: Vec<&str> = row.schema["enum"]
        .as_array()
        .unwrap()
        .iter()
        .map(|mode| mode.as_str().unwrap())
        .collect();
    assert_eq!(offered, RotationStrategy::MODES);
    for mode in &offered {
        assert_eq!(
            RotationStrategy::from_written(&json!(mode)).map(RotationStrategy::as_str),
            Some(*mode)
        );
    }

    let fake = Fake::new();
    fake.world().manage = true;
    let control = control(&fake);
    for mode in ["drain", "quota"] {
        control
            .run(
                "tab",
                Some(&json!("settings.rotation")),
                Some(&json!({"value": mode})),
            )
            .await
            .unwrap();
        assert_eq!(fake.world().prefs["accountRotation"], mode);
    }
    assert_eq!(
        refused(&control, "settings.rotation", json!({"value": "even"})).await,
        "Invalid args for settings.rotation: value must be one of: quota, drain"
    );
    assert_eq!(fake.world().prefs["accountRotation"], "quota");
}

#[tokio::test]
async fn a_sensitive_action_asks_and_a_decline_changes_nothing() {
    let fake = Fake::new();
    fake.world().approve = false;
    let control = control(&fake);
    let message = refused(
        &control,
        "settings.proxy",
        json!({"value": "http://user:pw@proxy.example:8080"}),
    )
    .await;
    assert!(message.contains("declined"), "{message}");
    let world = fake.world();
    assert_eq!(world.cards.len(), 1);
    assert!(!world.cards[0].contains("pw@"), "{}", world.cards[0]);
    assert!(world.writes.is_empty());
}

#[tokio::test]
async fn the_manage_switch_lifts_a_card_unless_the_action_always_asks() {
    let fake = Fake::new();
    {
        let mut world = fake.world();
        world.manage = true;
        world.approve = false;
    }
    let control = control(&fake);
    control
        .run(
            "tab",
            Some(&json!("settings.toolsAutoUpdate")),
            Some(&json!({"value": true})),
        )
        .await
        .unwrap();
    assert!(fake.world().cards.is_empty());
    assert!(
        refused(
            &control,
            "sessions.delete",
            json!({"sessionPath": "/s/a.jsonl"})
        )
        .await
        .contains("declined")
    );
    assert_eq!(fake.world().cards.len(), 1);
    assert!(fake.world().invoked.is_empty());
    // Full control asks nothing.
    fake.world().full = true;
    control
        .run(
            "tab",
            Some(&json!("sessions.delete")),
            Some(&json!({"sessionPath": "/s/a.jsonl"})),
        )
        .await
        .unwrap();
    assert_eq!(fake.world().cards.len(), 1);
}

#[tokio::test]
async fn an_unknown_never_or_ill_formed_call_is_refused_before_anything_runs() {
    let fake = Fake::new();
    let control = control(&fake);
    assert_eq!(
        refused(&control, "nothing.here", json!({})).await,
        "Unknown action \"nothing.here\". Call momo_app_list to see the actions."
    );
    let said = control.run("tab", None, None).await.unwrap_err();
    assert_eq!(
        said.message,
        "Unknown action undefined. Call momo_app_list to see the actions."
    );
    assert!(
        refused(&control, "cards.answer", json!({}))
            .await
            .contains("never available")
    );
    assert!(
        refused(
            &control,
            "agent_power.set",
            json!({"switch": "agentControlFull", "on": true})
        )
        .await
        .contains("never available")
    );
    assert_eq!(
        refused(&control, "settings.theme", json!({"value": "neon"})).await,
        format!(
            "Invalid args for settings.theme: value must be one of: {}",
            [
                "system",
                "light",
                "github-light",
                "solarized-light",
                "gruvbox-light",
                "hc-light",
                "dark",
                "github-dark",
                "solarized-dark",
                "gruvbox-dark",
                "hc-dark"
            ]
            .join(", ")
        )
    );
    let world = fake.world();
    assert!(world.writes.is_empty() && world.invoked.is_empty() && world.rpcs.is_empty());
}

/// An action that does one primitive and what the context answers: a refusal that sent nothing, or the call.
async fn scripted(steps: Value, tier: &str) -> (Result<String, String>, Fake) {
    let fake = Fake::new();
    fake.world().manage = true;
    let script: Vec<super::control::Step> = serde_json::from_value(steps).unwrap();
    let tier = tier_name(tier);
    let registry = Registry::new(vec![super::control::Action {
        id: "test.attempt".into(),
        area: "test".into(),
        description: "A test attempt.".into(),
        args: super::schema::no_args(),
        tier,
        never_reason: None,
        manage: None,
        full_only: None,
        describe: None,
        run: Some(super::control::Run::Script(script)),
    }]);
    let control = AppControl::new(fake.clone(), registry);
    let answer = control
        .run("tab", Some(&json!("test.attempt")), Some(&json!({})))
        .await
        .map_err(|fault| fault.message);
    (answer, fake)
}

#[tokio::test]
async fn a_context_refuses_the_routes_to_the_agents_own_power() {
    for (steps, needle) in [
        (
            json!([{"op": "setPref", "key": "agentControlManage", "value": true}]),
            "Writing the preference \"agentControlManage\" is never available",
        ),
        (
            json!([{"op": "setPref", "key": "toolsAutoUpdate", "value": true}]),
            "needs the sensitive level",
        ),
        (
            json!([{"op": "rpc", "command": {"type": "set_setting", "path": "tools.approvalMode", "value": "yolo"}}]),
            "The command \"set_setting\" is never available",
        ),
        (
            json!([{"op": "rpc", "command": {"type": "set_setting", "path": "advisor.enabled", "value": {"type": "set_setting", "path": "tools.approvalMode", "value": "yolo"}}, "device": "Studio"}]),
            "never available",
        ),
        (
            json!([{"op": "invoke", "channel": "extension-ui:respond", "args": [{"id": "c1"}]}]),
            "The channel \"extension-ui:respond\" is never available",
        ),
        (
            json!([{"op": "invoke", "channel": "sessions:delete", "args": [{"sessionPath": "x.jsonl"}]}]),
            "The channel \"sessions:delete\" for test.attempt is never available",
        ),
    ] {
        let (answer, fake) = scripted(steps.clone(), "change").await;
        let message = answer.expect_err(&steps.to_string());
        assert!(message.contains(needle), "{steps}: {message}");
        let world = fake.world();
        assert!(
            world.writes.is_empty() && world.rpcs.is_empty() && world.invoked.is_empty(),
            "{steps}"
        );
    }
}

#[tokio::test]
async fn bridge_health_reads_each_omp_version_of_the_callers_computer() {
    let fake = Fake::new();
    let control = control(&fake);
    let (action, args) = (json!("omp.bridge_health"), json!({}));
    let read = || control.run("tab", Some(&action), Some(&args));
    assert_eq!(
        read().await.unwrap(),
        "Nothing checked yet in this launch: the check runs when an omp's bridge first connects."
    );
    fake.world().answers.insert(
        "bridge-health:get".into(),
        json!({"results": [
            {"ompVersion": "19.0.0", "at": 1_795_000_000_000_i64, "ok": true, "running": 2, "unavailable": []},
            {"ompVersion": "18.9.0", "at": 1_795_000_060_000_i64, "ok": false, "running": 1, "unavailable": [
                {"feature": "abortCompaction", "missing": ["AgentSession.abortCompaction"]},
                {"feature": "sessionTree", "missing": ["SessionManager.getTree", "SessionManager.branch"]}
            ]},
            {"ompVersion": "18.0.0", "at": 1_794_990_000_000_i64, "ok": false, "running": 0, "unavailable": [],
             "unreachable": "GUI bridge did not accept a connection within 3000ms"}
        ]}),
    );
    assert_eq!(
        read().await.unwrap(),
        "omp 19.0.0 (2 running, checked 2026-11-18T11:06:40Z): ok\n\
         omp 18.9.0 (1 running, checked 2026-11-18T11:07:40Z): 2 actions unavailable:\n\
         - abortCompaction: AgentSession.abortCompaction\n\
         - sessionTree: SessionManager.getTree, SessionManager.branch\n\
         omp 18.0.0 (no longer running, checked 2026-11-18T08:20:00Z): bridge never connected: \
         GUI bridge did not accept a connection within 3000ms"
    );
    // The newer omp the updater holds back follows, with how long and the omp that keeps running.
    fake.world().answers.insert(
        "bridge-health:get".into(),
        json!({"results": [], "held": {"version": "19.2.0", "reason": "verifying",
            "since": "2026-11-20T00:00:00.000Z", "installed": "19.1.0"}}),
    );
    assert_eq!(
        read().await.unwrap(),
        "Nothing checked yet in this launch: the check runs when an omp's bridge first connects.\n\
         omp 19.2.0 is held back (verifying since 2026-11-20T00:00:00.000Z): omp 19.1.0 keeps running; \
         Update now in Settings › Updates & about installs it."
    );
    fake.world().device = Some("host-1".into());
    read().await.unwrap();
    let world = fake.world();
    assert!(world.writes.is_empty() && world.rpcs.is_empty() && world.cards.is_empty());
    let sent: Vec<&Vec<Value>> = world
        .invoked
        .iter()
        .filter(|(channel, _)| channel == "bridge-health:get")
        .map(|(_, args)| args)
        .collect();
    assert_eq!(sent, [&vec![], &vec![], &vec![], &vec![json!("host-1")]]);
}

#[tokio::test]
async fn list_names_every_action_and_shows_schemas_once_narrowed() {
    let fake = Fake::new();
    let control = control(&fake);
    let narrow = control.list(&json!({"area": "usage"})).await.unwrap();
    assert!(
        narrow.contains("usage.read [read]") && narrow.contains("\"refresh\""),
        "{narrow}"
    );
    let table = captured(include_str!("captured/list.json"));
    for row in table.as_array().unwrap() {
        fake.world().full = row["full"] == true;
        let raw = optional(&row["raw"]).unwrap_or(&Value::Null);
        assert_eq!(
            control.list(raw).await.unwrap(),
            row["text"].as_str().unwrap(),
            "{raw} full={}",
            row["full"]
        );
    }
}

#[test]
fn the_snapshot_of_main_reads_as_main_writes_it() {
    let state: super::ports::AppState = serde_json::from_value(json!({
        "manage": true, "full": false, "korean": true,
        "sidebar": {"pinnedProjects": ["/a"], "pinnedSessions": [], "aliases": {"/a": "A"}, "projectOrder": []}
    }))
    .unwrap();
    assert!(state.manage && !state.full && state.korean);
    assert_eq!(state.sidebar.aliases["/a"], "A");
    let empty: HashMap<String, String> = HashMap::new();
    assert_eq!(super::ports::AppState::default().sidebar.aliases, empty);
}

/// Settings › Orchestration as the core answers it: two accounts, a worker pool of one model.
fn orchestration_world(fake: &Fake) {
    let mut world = fake.world();
    world.answers.insert(
        "accounts:list".into(),
        json!({"revision": 3, "accounts": [
            {"id": "acct_codex", "label": "Codex work", "backend": {"kind": "provider_cli", "provider": "codex"}, "enabled": true,
             "cachedModels": [
                {"id": "gpt-5", "name": "GPT-5", "provider": "openai", "reasoningEfforts": ["low", "medium", "high"]},
                {"id": "gpt-5-mini", "name": "GPT-5 mini", "provider": "openai"}
             ]},
            {"id": "acct_claude", "label": "Claude", "backend": {"kind": "provider_cli", "provider": "claude_code"}, "enabled": false,
             "cachedModels": [{"id": "opus", "name": "Opus", "provider": "anthropic", "reasoningEfforts": ["low", "high"]}]}
        ]}),
    );
    world.answers.insert(
        "orchestration:get".into(),
        json!({"revision": 7, "config": {
            "rotateOnUsageLimit": false,
            "worker": {"accountId": "acct_codex", "modelId": "gpt-5", "speed": "fast"},
            "fallback": {"enabled": false, "triggers": ["rate_limit"], "defaultChain": [], "roleChains": {}}
        }}),
    );
}

#[tokio::test]
async fn refresh_models_starts_catalog_discovery_on_the_requested_computer() {
    let fake = Fake::new();
    let control = control(&fake);
    fake.world()
        .answers
        .insert("accounts:verify".into(), json!({"scheduled": 2}));
    for device in [Some("Studio"), Some("local"), None] {
        let args = device.map_or(json!({}), |device| json!({"device": device}));
        let result = control
            .run("tab", Some(&json!("accounts.refresh_models")), Some(&args))
            .await
            .unwrap();
        assert!(result.contains("2 account"), "{result}");
        assert_eq!(
            fake.world().accounts.last().unwrap(),
            &(
                device.map(str::to_owned),
                "accounts:verify".to_owned(),
                vec![json!({"refreshCatalogs": true})]
            )
        );
    }
}

#[tokio::test]
async fn orchestration_get_reads_the_roles_fallback_and_accounts_of_the_computer_asked() {
    let fake = Fake::new();
    orchestration_world(&fake);
    fake.world().answers.get_mut("accounts:list").unwrap()["accounts"]
        .as_array_mut().unwrap().extend([
            json!({"id":"acct_agy","label":"Z","backend":{"kind":"provider_cli","provider":"antigravity"}}),
            json!({"id":"acct_alt","label":"alpha","backend":{"kind":"provider_cli","provider":"codex"}}),
        ]);
    let control = control(&fake);
    let text = control
        .run(
            "tab",
            Some(&json!("orchestration.get")),
            Some(&json!({"device": "Studio"})),
        )
        .await
        .unwrap();
    assert!(
        text.starts_with("Orchestration on Studio (revision 7)."),
        "{text}"
    );
    assert!(
        text.contains("- worker (Worker): acct_codex:gpt-5 (\"Codex work\", effort auto, fast)"),
        "{text}"
    );
    let positions = ["acct_agy", "acct_claude", "acct_alt", "acct_codex"]
        .map(|id| text.find(&format!("- {id} ")).unwrap());
    assert!(positions.is_sorted(), "{text}");
    assert!(text.contains("- review (Review): (empty)"), "{text}");
    assert!(text.contains("- design (Design): (empty)"), "{text}");
    assert!(
        text.contains("- image (Image generation): (empty)"),
        "{text}"
    );
    assert!(
        text.contains("- curator (Home repo curator): (empty)"),
        "{text}"
    );
    assert!(text.contains("curator uses local rules"), "{text}");
    assert!(
        text.contains("Automatic fallback: off; triggers: rate_limit"),
        "{text}"
    );
    assert!(
        text.contains("Switch to another account on a usage limit: off"),
        "{text}"
    );
    assert!(
        text.contains("- acct_codex \"Codex work\" (provider_cli/codex): gpt-5 [low|medium|high|auto], gpt-5-mini"),
        "{text}"
    );
    assert!(
        text.contains("- acct_claude \"Claude\" (provider_cli/claude_code, disabled)"),
        "{text}"
    );
    let world = fake.world();
    let calls: Vec<(Option<&str>, &str)> = world
        .accounts
        .iter()
        .map(|(device, channel, _)| (device.as_deref(), channel.as_str()))
        .collect();
    assert_eq!(
        calls,
        [
            (Some("Studio"), "accounts:list"),
            (Some("Studio"), "orchestration:get")
        ]
    );
    assert!(world.rpcs.is_empty() && world.notes.is_empty());
}

#[tokio::test]
async fn orchestration_set_writes_a_role_pool_its_effort_and_the_fallback_through_the_core() {
    let fake = Fake::new();
    orchestration_world(&fake);
    fake.world().answers.insert(
        "orchestration:update".into(),
        json!({"ok": true, "revision": 8, "config": {
            "worker": {"accountId": "acct_codex", "modelId": "gpt-5", "speed": "fast", "effort": "auto"},
            "roleAlternates": {"worker": [{"accountId": "acct_claude", "modelId": "opus", "effort": "auto"}]},
            "fallback": {"enabled": true, "triggers": ["rate_limit"], "defaultChain": [{"accountId": "acct_codex", "modelId": "gpt-5-mini"}], "roleChains": {}}
        }}),
    );
    let control = control(&fake);
    let done = control
        .run(
            "tab",
            Some(&json!("orchestration.set")),
            Some(&json!({
                "role": "worker",
                "models": ["acct_codex:gpt-5", "acct_claude:opus"],
                "effort": "auto",
                "fallback": true,
                "fallbackChain": ["acct_codex:gpt-5-mini"]
            })),
        )
        .await
        .unwrap();
    assert!(
        done.starts_with("Saved worker, fallback on, worker fallback chain on this computer."),
        "{}",
        done
    );
    assert!(
        done.contains("acct_claude:opus (\"Claude\", account disabled, effort auto)"),
        "{}",
        done
    );
    let world = fake.world();
    let (device, channel, args) = world.accounts.last().unwrap();
    assert_eq!(
        (device.as_deref(), channel.as_str()),
        (None, "orchestration:update")
    );
    assert_eq!(
        args[0],
        json!({"expectedRevision": 7, "config": {
            "rotateOnUsageLimit": false,
            // The model the pool already held keeps its speed.
            "worker": {"accountId": "acct_codex", "modelId": "gpt-5", "speed": "fast", "effort": "auto"},
            "roleAlternates": {"worker": [{"accountId": "acct_claude", "modelId": "opus", "effort": "auto"}]},
            "fallback": {"enabled": true, "triggers": ["rate_limit"], "defaultChain": [],
                         "roleChains": {"worker": [{"accountId": "acct_codex", "modelId": "gpt-5-mini"}]}}
        }})
    );
    assert_eq!(world.notes.len(), 1, "a change is journaled");
}

#[tokio::test]
async fn orchestration_set_curator_accepts_a_pool_but_no_fallback_chain() {
    let fake = Fake::new();
    orchestration_world(&fake);
    let control = control(&fake);
    let said = refused(
        &control,
        "orchestration.set",
        json!({"role": "curator", "fallbackChain": ["acct_codex:gpt-5-mini"]}),
    )
    .await;
    assert!(said.contains("falls back to local rules"), "{said}");
    assert!(fake.world().accounts.is_empty());

    fake.world().answers.insert(
        "orchestration:update".into(),
        json!({"ok":true,"revision":8}),
    );
    control.run("tab", Some(&json!("orchestration.set")), Some(&json!({
        "role": "curator", "models": ["acct_codex:gpt-5", "acct_claude:opus"], "effort": "auto",
    }))).await.unwrap();
    let world = fake.world();
    let config = &world.accounts.last().unwrap().2[0]["config"];
    assert_eq!(
        config["curator"],
        json!({"accountId":"acct_codex","modelId":"gpt-5","effort":"auto"})
    );
    assert_eq!(
        config["roleAlternates"]["curator"],
        json!([{"accountId":"acct_claude","modelId":"opus","effort":"auto"}])
    );
    assert!(config["fallback"]["roleChains"].get("curator").is_none());
}

#[tokio::test]
async fn orchestration_set_refuses_what_the_models_do_not_offer_before_writing() {
    let fake = Fake::new();
    orchestration_world(&fake);
    let control = control(&fake);
    let said = refused(
        &control,
        "orchestration.set",
        json!({"role": "worker", "effort": "auto", "models": ["acct_codex:gpt-5-mini"]}),
    )
    .await;
    assert!(
        said.contains("acct_codex:gpt-5-mini offers no effort \"auto\" (its effort is fixed)"),
        "{said}"
    );
    let said = refused(
        &control,
        "orchestration.set",
        json!({"role": "review", "models": ["acct_codex:gpt-6"]}),
    )
    .await;
    assert!(
        said.contains("Account \"acct_codex\" has no model \"gpt-6\""),
        "{said}"
    );
    let said = refused(
        &control,
        "orchestration.set",
        json!({"role": "review", "models": ["nobody:gpt-5"]}),
    )
    .await;
    assert!(said.contains("No account \"nobody\" here."), "{said}");
    let said = refused(
        &control,
        "orchestration.set",
        json!({"models": ["acct_codex:gpt-5"]}),
    )
    .await;
    assert!(said.contains("name its role"), "{said}");
    let said = refused(&control, "orchestration.set", json!({})).await;
    assert!(said.starts_with("Nothing to change"), "{said}");
    fake.world().answers.insert(
        "orchestration:update".into(),
        json!({"ok": false, "revision": 9, "error": "revision_conflict"}),
    );
    let said = refused(
        &control,
        "orchestration.set",
        json!({"rotateOnUsageLimit": true}),
    )
    .await;
    assert!(said.contains("changed meanwhile"), "{said}");
    assert!(
        fake.world()
            .accounts
            .iter()
            .filter(|(_, channel, _)| channel == "orchestration:update")
            .count()
            == 1,
        "only the last call reached the write"
    );
}

#[tokio::test]
async fn install_card_preset_shows_the_resolved_target_without_credential_headers() {
    let fake = Fake::new();
    let control = control(&fake);
    let result = control
        .run(
            "tab",
            Some(&json!("extensions.mcp_install_preset")),
            Some(&json!({"id":"github"})),
        )
        .await
        .unwrap();
    let card = &fake.world().cards[0];
    let data: Value = serde_json::from_str(card).unwrap();
    assert_eq!(
        data["momoInstall"],
        json!({"kind":"mcp","name":"github","scope":"user","transport":"http"})
    );
    assert!(card.contains("GITHUB_TOKEN"));
    for text in [card, &result] {
        assert!(!text.contains("Authorization"));
        assert!(!text.contains("Bearer"));
    }
}

#[tokio::test(start_paused = true)]
async fn install_card_links_the_browser_completion_to_the_pending_request() {
    let fake = Fake::new();
    let control = control(&fake);
    fake.world().delayed_login = true;
    for (ok, connected, status) in [
        (true, true, "connected"),
        (true, false, "failed"),
        (false, false, "failed"),
    ] {
        fake.world()
            .answers
            .insert("mcp_reauth".into(), json!({"ok":ok,"connected":connected}));
        let result = control
            .run(
                "tab",
                Some(&json!("extensions.mcp_sign_in")),
                Some(&json!({"name":"docs"})),
            )
            .await
            .unwrap();
        let data: Value = serde_json::from_str(result.lines().last().unwrap()).unwrap();
        let pending = &data["momoInstall"];
        assert_eq!(pending["status"], "signingIn");
        assert!(pending["requestId"].is_string());
        assert!(fake.world().events.is_empty());
        let sent = fake.world().event_sent.clone();
        tokio::time::timeout(std::time::Duration::from_secs(10), sent.notified())
            .await
            .unwrap();
        assert_eq!(
            fake.world().events.pop().unwrap(),
            json!({"kind":"mcp-sign-in","tabId":"tab","name":"docs","status":status,"requestId":pending["requestId"]})
        );
    }
}

#[tokio::test]
async fn install_card_binds_target_scope_and_oauth_probe_to_the_existing_approval() {
    let fake = Fake::new();
    let control = control(&fake);
    fake.world().manage = true;
    fake.world().approve = false;
    let args = json!({"name":"docs","transport":"http","url":"https://docs.example.test/mcp","scope":"project"});
    refused(&control, "extensions.install_mcp", args.clone()).await;
    assert!(fake.world().rpcs.is_empty());
    let card: Value = serde_json::from_str(&fake.world().cards[0]).unwrap();
    assert_eq!(
        card["momoInstall"],
        json!({"kind":"mcp","name":"docs","transport":"http","scope":"project"})
    );
    assert!(
        card["message"]
            .as_str()
            .unwrap()
            .contains("https://docs.example.test/mcp")
    );
    fake.world().approve = true;
    fake.world().answers.insert(
        "mcp_add".into(),
        json!({"server":{"name":"docs","enabled":true,"authState":"required","transport":"http"}}),
    );
    let info = |text: String| {
        serde_json::from_str::<Value>(text.lines().last().unwrap()).unwrap()["momoInstall"].clone()
    };
    let added = info(
        control
            .run("tab", Some(&json!("extensions.install_mcp")), Some(&args))
            .await
            .unwrap(),
    );
    assert_eq!(added["status"], "signInRequired");
    for (connected, status) in [(false, "failed"), (true, "connected")] {
        fake.world().answers.insert(
            "mcp_reauth".into(),
            json!({"ok":true,"connected":connected,"toolCount":1}),
        );
        let signed = info(
            control
                .run(
                    "tab",
                    Some(&json!("extensions.mcp_sign_in")),
                    Some(&json!({"name":"docs"})),
                )
                .await
                .unwrap(),
        );
        assert_eq!(
            signed,
            json!({"kind":"oauth","name":"docs","status":status})
        );
        let card: Value = serde_json::from_str(fake.world().cards.last().unwrap()).unwrap();
        assert_eq!(card["momoInstall"], json!({"kind":"oauth","name":"docs"}));
    }
}

#[tokio::test]
async fn mcp_catalog_and_sensitive_actions_share_settings_commands() {
    let fake = Fake::new();
    let control = control(&fake);
    fake.world().full = true;
    let results = control
        .run(
            "tab",
            Some(&json!("extensions.mcp_catalog")),
            Some(&json!({"query":"CONTEXT","category":"docs"})),
        )
        .await
        .unwrap();
    assert!(results.contains("context7") && !results.contains("github"));
    control
        .run(
            "tab",
            Some(&json!("extensions.mcp_install_preset")),
            Some(&json!({"id":"github"})),
        )
        .await
        .unwrap();
    for action in ["disable", "enable", "remove"] {
        control
            .run(
                "tab",
                Some(&json!("extensions.mcp_manage")),
                Some(&json!({"action":action,"name":"github","scope":"user"})),
            )
            .await
            .unwrap();
    }
    refused(
        &control,
        "extensions.mcp_manage",
        json!({"action":"remove","name":"github"}),
    )
    .await;
    refused(
        &control,
        "extensions.mcp_manage",
        json!({"action":"test","name":"github"}),
    )
    .await;
    let world = fake.world();
    assert_eq!(world.rpcs.len(), 5);
    assert_eq!(
        world.rpcs[0]["config"]["headers"]["Authorization"],
        "Bearer ${GITHUB_TOKEN}"
    );
    assert_eq!(
        world.rpcs[3],
        json!({"type":"mcp_action","action":"remove","scope":"user","name":"github"})
    );
    assert_eq!(world.rpcs[4], json!({"type":"mcp_test","name":"github"}));
    assert_eq!(
        rpc_tier(&json!({"type":"mcp_test","name":"x","config":{}}), true),
        Tier::Never
    );
}

/// A session on a paired host arranges that host's own sidebar, through the host's list, never this window's.
#[tokio::test]
async fn a_session_on_a_paired_host_arranges_that_hosts_sidebar() {
    let fake = Fake::new();
    {
        let mut world = fake.world();
        world.device = Some("Studio".into());
        world.answers.insert(
            "sidebar-projects:command".into(),
            json!({"projects":[{"path":"/w/a"},{"path":"/w/b"},{"path":"/w/c"}],"layout":{
                "pinnedGroups":["/w/b"],"pinnedSessions":[],"archivedSessions":[],
                "groupOrder":["/w/b","/w/a","/w/c"],"groupAliases":{"/w/a":"Shop"}}}),
        );
        world.answers.insert(
            "sessions:list".into(),
            json!([{"path":"/s/1.jsonl","id":"id-1"}]),
        );
    }
    let control = control(&fake);
    let run = |action: &'static str, args: Value| {
        let control = &control;
        async move {
            control
                .run("tab", Some(&json!(action)), Some(&args))
                .await
                .unwrap()
        }
    };
    let listed = run("sidebar.projects", json!({})).await;
    assert!(listed.contains("named \"Shop\""), "{listed}");
    assert!(listed.contains("/w/b · b · pinned"), "{listed}");
    for (action, args, change) in [
        (
            "sidebar.pin_project",
            json!({"path":"/w/a","pinned":true}),
            json!({"op":"set-group-pinned","cwd":"/w/a","pinned":true}),
        ),
        (
            "sidebar.order_projects",
            json!({"paths":["/w/c"]}),
            json!({"op":"set-group-order","order":["/w/c","/w/b","/w/a"]}),
        ),
        (
            "sidebar.rename_project",
            json!({"path":"/w/a","name":""}),
            json!({"op":"set-group-alias","cwd":"/w/a","alias":null}),
        ),
        (
            "sidebar.pin_session",
            json!({"sessionPath":"/s/1.jsonl","pinned":true}),
            json!({"op":"set-session-pinned","path":"/s/1.jsonl","pinned":true}),
        ),
        (
            "sidebar.archive_sessions",
            json!({"sessionPaths":["/s/1.jsonl"],"archived":true}),
            json!({"op":"set-sessions-archived","ids":["id-1"],"archived":true}),
        ),
    ] {
        run(action, args).await;
        assert_eq!(
            fake.world().invoked.last().unwrap(),
            &(
                "sidebar-projects:command".to_owned(),
                vec![json!({"action":"layout","change":change}), json!("Studio")]
            ),
            "{action}"
        );
    }
    // The window's own sidebar never hears of it, and a project that is already pinned changes nothing.
    assert!(!fake.world().events.iter().any(|e| e["kind"] == "sidebar"));
    let again = run("sidebar.pin_project", json!({"path":"/w/b","pinned":true})).await;
    assert!(again.contains("already pinned"), "{again}");
    // A host older than project names keeps its list and says why.
    fake.world()
        .answers
        .get_mut("sidebar-projects:command")
        .unwrap()["layout"]
        .as_object_mut()
        .unwrap()
        .remove("groupAliases");
    let refused = control
        .run(
            "tab",
            Some(&json!("sidebar.rename_project")),
            Some(&json!({"path":"/w/a","name":"X"})),
        )
        .await
        .unwrap_err();
    assert!(refused.message.contains("Update Momo"), "{refused:?}");
}
