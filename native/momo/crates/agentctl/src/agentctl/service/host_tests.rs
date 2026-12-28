//! What the core derives from main's snapshot itself: the tombstones from its own record, where an asleep tab's
//! session runs on its paired host, and the saved-session rows a list or search answers.

use serde_json::{Value, json};

use super::{DeletedPath, HostState, ListedSession, Tombstones};
use crate::agentctl::service::types::{OpenElsewhere, StoredWork};

fn state(value: Value) -> HostState {
    serde_json::from_value(value).unwrap()
}

fn listed(value: Value) -> ListedSession {
    serde_json::from_value(value).unwrap()
}

#[test]
fn tombstones_name_each_saved_id_by_its_oldest_deletion_and_this_computers_alone() {
    let entry = |path: &str, device: Option<&str>, at: f64| DeletedPath {
        path: path.to_owned(),
        device: device.map(str::to_owned),
        at,
    };
    let tombstones = Tombstones::of_entries(vec![
        entry("/s/2026_kid.jsonl", Some("d1"), 1.0),
        entry("/s/2027_kid.jsonl", None, 2.0),
        entry("/s/x_own.jsonl", None, 3.0),
        entry("native-id", None, 4.0),
        entry("C:\\s\\y_win.jsonl", Some(""), 5.0),
    ]);
    assert_eq!(tombstones.by_path.len(), 5);
    assert_eq!(tombstones.by_id.get("kid"), Some(&1.0));
    assert_eq!(tombstones.by_id.get("own"), Some(&3.0));
    assert_eq!(tombstones.by_id.get("win"), Some(&5.0));
    assert!(!tombstones.by_id.contains_key("native-id"));
    let local = tombstones.local_by_id.as_ref().unwrap();
    assert_eq!(local.get("kid"), Some(&2.0));
    assert_eq!(local.get("own"), Some(&3.0));
    assert_eq!(local.get("win"), Some(&5.0));
}

#[test]
fn a_snapshot_that_names_its_tombstones_keeps_them() {
    let named = state(json!({ "deleted": { "byId": { "gone": 7.0 } } }));
    assert_eq!(named.deleted_at_id("gone"), Some(7.0));
}

#[test]
fn a_local_chat_pin_uses_the_first_local_deletion_with_legacy_or_partial_id_indexes() {
    let mut snapshot = json!({"deleted":{
        "byPath":[
            {"path":"chat_peer.jsonl","device":"d","at":1.0},
            {"path":"old_both.jsonl","device":"d","at":1.0},
            {"path":"a_both.jsonl","at":2.0},
            {"path":"b_both.jsonl","at":3.0}
        ],
        "byId":{"peer":1.0,"both":1.0,"unknown":4.0}
    }});
    let old = state(snapshot.clone());
    assert_eq!(old.deleted_local_id("both"), Some(2.0));
    assert_eq!(old.deleted_local_id("peer"), None);
    assert_eq!(old.deleted_local_id("unknown"), Some(4.0));
    snapshot["deleted"]["localById"] = json!({});
    let partial = state(snapshot.clone());
    assert_eq!(partial.deleted_local_id("both"), Some(2.0));
    assert_eq!(partial.deleted_local_id("peer"), None);
    assert_eq!(partial.deleted_local_id("unknown"), None);
    snapshot["deleted"]["localById"] = json!({"both":0.5});
    assert_eq!(state(snapshot).deleted_local_id("both"), Some(0.5));
}

#[test]
fn an_asleep_tab_on_a_paired_hosts_session_reads_what_that_hosts_tab_does() {
    let tab = |id: &str, status: &str, device: Value| {
        json!({ "tabId": id, "title": id, "cwd": "/w", "status": status, "busy": false, "asks": [], "hidden": false,
                "sessionPath": format!("/s/{id}.jsonl"), "device": device })
    };
    let read = state(json!({
        "tabs": [tab("a", "asleep", json!("d1")), tab("b", "asleep", json!("d1")), tab("c", "ready", json!("d1")),
                 tab("d", "asleep", Value::Null), tab("e", "asleep", json!("d1"))],
        "summaries": { "d1": [
            { "sessionPath": "/s/a.jsonl", "status": "running", "settling": true, "openFor": "mini" },
            { "sessionPath": "/s/b.jsonl", "status": "ready", "ask": "input" },
            { "sessionPath": "/s/c.jsonl", "status": "running" },
            { "sessionPath": "/s/e.jsonl", "status": "starting" },
        ], "": [{ "sessionPath": "/s/d.jsonl", "status": "running" }] },
    }));
    let open = |id: &str| {
        read.tabs
            .iter()
            .find(|tab| tab.tab_id == id)
            .unwrap()
            .host_open
            .clone()
    };
    assert_eq!(
        open("a"),
        Some(OpenElsewhere {
            holder: Some("mini".into()),
            work: Some(StoredWork::Background)
        })
    );
    assert_eq!(open("b").unwrap().work, Some(StoredWork::Waiting));
    // Running here, on this computer, or not up on the host: nothing to say.
    assert_eq!(open("c"), None);
    assert_eq!(open("d"), None);
    assert_eq!(open("e"), None);
}

#[test]
fn a_search_keeps_hits_and_titles_never_a_hidden_row() {
    let read = state(json!({}));
    let rows = || {
        vec![
            listed(
                json!({ "id": "1", "path": "/s/1.jsonl", "title": "Parser FIX", "messageCount": 3, "modified": "m" }),
            ),
            listed(
                json!({ "id": "2", "path": "/s/2.jsonl", "title": null, "firstMessage": "nothing" }),
            ),
            listed(
                json!({ "id": "3", "path": "/s/3.jsonl", "title": "Other", "snippet": "a fix there" }),
            ),
            listed(
                json!({ "id": "4", "path": "/s/4.jsonl", "title": "fix secret", "hidden": true }),
            ),
            listed(
                json!({ "id": "5", "path": "/s/5.jsonl", "title": "", "firstMessage": "please fix", "tabId": "t5" }),
            ),
        ]
    };
    let ids =
        |rows: Vec<super::StoredSession>| rows.into_iter().map(|row| row.id).collect::<Vec<_>>();
    assert_eq!(
        ids(read.stored_rows(None, Some("fix"), rows())),
        ["1", "3", "5"]
    );
    // No search, or an empty one: every row, hidden ones as hidden.
    let all = read.stored_rows(None, None, rows());
    assert_eq!(ids(all.clone()), ["1", "2", "3", "4", "5"]);
    assert_eq!(ids(read.stored_rows(None, Some(""), rows())).len(), 5);
    assert_eq!(all[0].messages, 3);
    assert_eq!(all[1].title, "");
    assert!(all[3].hidden);
    assert_eq!(all[4].tab_id.as_deref(), Some("t5"));
    assert_eq!(all[2].snippet.as_deref(), Some("a fix there"));
}

#[test]
fn a_row_no_tab_here_holds_says_where_it_is_open() {
    let read = state(json!({
        "devices": [{ "id": "d1", "name": "Desk", "state": "online" }],
        "summaries": {
            "": [{ "sessionPath": "/s/here.jsonl", "status": "running", "openFor": "phone" },
                 { "sessionPath": "/s/own.jsonl", "status": "running" }],
            "d1": [{ "sessionPath": "/s/far.jsonl", "status": "ready", "openFor": "mini" }],
        },
    }));
    let here = read.stored_rows(
        None,
        None,
        vec![
            listed(json!({ "id": "h", "path": "/s/here.jsonl" })),
            listed(json!({ "id": "o", "path": "/s/own.jsonl" })),
            listed(json!({ "id": "t", "path": "/s/here.jsonl", "tabId": "tab1" })),
        ],
    );
    assert_eq!(
        here[0].elsewhere,
        Some(OpenElsewhere {
            holder: Some("phone".into()),
            work: Some(StoredWork::Turn)
        })
    );
    // This computer's own window holds it: a tab here, not elsewhere.
    assert_eq!(here[1].elsewhere, None);
    assert_eq!(here[2].elsewhere, None);
    assert_eq!(here[0].device, None);
    let far = read.stored_rows(
        Some("d1"),
        None,
        vec![
            listed(json!({ "id": "f", "path": "/s/far.jsonl" })),
            listed(json!({ "id": "w", "path": "/s/window.jsonl", "heldOnHost": true })),
            listed(json!({ "id": "c", "path": "/s/closed.jsonl" })),
        ],
    );
    assert_eq!(far[0].device_name.as_deref(), Some("Desk"));
    assert_eq!(
        far[0].elsewhere,
        Some(OpenElsewhere {
            holder: Some("mini".into()),
            work: Some(StoredWork::Idle)
        })
    );
    // Held in the host's own window, which its summaries leave out: idle as far as they say.
    assert_eq!(
        far[1].elsewhere,
        Some(OpenElsewhere {
            holder: None,
            work: Some(StoredWork::Idle)
        })
    );
    assert_eq!(far[2].elsewhere, None);
    // Main's own name for the host, the one its tabs carry, wins over the device list's.
    let named = read.stored_rows(
        Some("d1"),
        None,
        vec![listed(
            json!({ "id": "n", "path": "/s/n.jsonl", "deviceName": "Desk (office)" }),
        )],
    );
    assert_eq!(named[0].device_name.as_deref(), Some("Desk (office)"));
    // A host whose summaries are not known: held there, its work unknown; its name is its id.
    let unknown = state(json!({})).stored_rows(
        Some("d2"),
        None,
        vec![listed(
            json!({ "id": "w", "path": "/s/window.jsonl", "heldOnHost": true }),
        )],
    );
    assert_eq!(unknown[0].elsewhere, Some(OpenElsewhere::default()));
    assert_eq!(unknown[0].device_name.as_deref(), Some("d2"));
}

#[test]
fn an_outside_caller_stands_in_as_a_ready_idle_tab() {
    let read =
        state(json!({ "outsideCallers": { "outside:cli#1": { "title": "cli", "cwd": "/w" } } }));
    let tab = read.outside_caller("outside:cli#1").unwrap();
    assert_eq!(tab.tab_id, "outside:cli#1");
    assert_eq!(tab.title, "cli");
    assert_eq!(tab.cwd, "/w");
    assert!(!tab.busy && !tab.hidden && tab.asks.is_empty());
}

#[test]
fn pool_rows_and_live_observations_match_the_control_tabs_main_used_to_assemble() {
    let asks = json!([{ "id": "card", "request": { "method": "confirm", "title": "Continue?" } }]);
    let local = json!({
        "tabId": "child", "agentOpened":true, "cwd": "/w", "status": "starting", "title": null, "task": "Fix",
        "sessionPath": "/s", "openedBySession": "/parent", "formerIds": ["old"],
        "queued": true, "slow": true, "message": "Starting omp", "facts": {"busy": true, "runningSince": 42},
        "hasDraft": true, "sessionMoved": true, "viewerCount": 2, "shared": true
    });
    let profile = tempfile::tempdir().unwrap();
    let file = profile.path().join("prefs.json");
    crate::prefs::set(file.to_str().unwrap(), "sidebar.agentHidden", json!(["/s"])).unwrap();
    let observed = state(json!({
        "prefsFile": file,
        "observed": [
            {"row": local, "window": "2", "opener": "parent", "asks": asks,
             "peers": ["other"], "laneTab": "lane", "reconnecting": true,
             "processTag": "tag", "ompPid": 21, "webEdits": "dirty"},
            {"row": {"tabId": "child", "status": "exited", "message": "a viewer's stale row"}, "window": "1"},
            {"row": {"tabId": "peer", "title": "Far", "device": "d", "status": "error", "message": "lost",
                     "sessionPath": "/s", "active": true, "facts": null, "slow": true},
             "window": "1", "opener": "parent", "parentKnown": true,
             "deviceName": "Laptop", "viewing": true, "laneTab": "wrong", "ompPid": 99,
             "reconnecting": true, "sessionHeld": true, "prompted": true,
             // A legacy observation cannot supply an answer to a pending close.
             "closeAnswer": {"closeId": 1, "outcome":"in-use"}}
        ]
    }));
    let previous = state(json!({
        "hosted": [
            {"tab": {"tabId":"child", "title":"Fix", "task":"Fix", "cwd":"/w", "status":"starting",
                     "startWait":"queued", "sessionPath":"/s", "openedBySession":"/parent", "formerIds":["old"],
                     "busy":true, "busySince":42, "asks":asks, "hidden":true, "autoClosable":true,
                     "agentWorker":true, "restored":true, "looked":true, "drafting":true, "userTouched":true, "sessionMoved":true,
                     "laneTab":"lane", "processTag":"tag", "ompPid":21, "webEdits":"dirty"},
             "window": "2", "opener": "parent", "peers": ["other"]},
            {"tab": {"tabId":"peer", "title":"Far", "device":"d", "deviceName":"Laptop", "status":"error",
                     "sessionPath":"/s", "failure":"lost", "looked":true, "reconnecting":true,
                     "viewing":true, "sessionHeld":true, "userTouched":true},
             "window":"1", "opener":"parent"}
        ]
    }));
    assert_eq!(observed.tabs, previous.tabs);
    assert_eq!(observed.window_of, previous.window_of);
    assert_eq!(observed.parents, previous.parents);
    assert_eq!(observed.checkout_peers, previous.checkout_peers);
}

#[test]
fn a_paired_start_failure_keeps_the_reason_even_when_only_a_code_arrives() {
    let describe = |extra: Value| {
        let mut row = json!({"tabId":"peer","device":"d","status":"error"});
        row.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let seen = state(json!({"observed":[{"row":row,"window":"1"}]}));
        super::super::text::start_failure(&seen.tabs[0])
    };
    for detail in [
        json!({"code":"needs_account"}),
        json!({"needsAccount":true}),
        json!({"message":"account `acc_fixture_gone` verification failed: account is not registered"}),
    ] {
        let msg = describe(detail);
        assert!(
            msg.contains("Settings") && !msg.contains("acc_") && !msg.contains("omp"),
            "{msg}"
        );
    }
    let refused = describe(json!({"code":"folder_not_found"}));
    assert!(
        refused.contains("folder_not_found") && !refused.contains("omp"),
        "{refused}"
    );
    let failed = describe(json!({"message":"omp exited: folder not found"}));
    assert!(
        failed.contains("folder not found") && !failed.contains("omp"),
        "{failed}"
    );
}

#[test]
fn only_an_agent_worker_with_a_live_parent_is_auto_closable() {
    let observed = state(json!({
        "observed": [
            {"row": {"tabId":"child", "agentOpened":true, "status":"starting", "slow":true}, "window":"1",
             "opener":"parent", "parentKnown":true},
            {"row": {"tabId":"run", "status":"exited", "message":"Exit 1"}, "window":"1",
             "opener":"parent"},
            {"row": {"tabId":"orphan", "status":"ready", "sessionPath": null}, "window":"1"},
            {"row": {"tabId":"handed", "status":"ready", "sessionPath": "/s/user.jsonl"}, "window":"1",
             "opener":"parent"},
            // #602: a relaunch restored the worker, and its bot's chat is not back to be named its opener.
            {"row": {"tabId":"left", "agentOpened":true, "status":"asleep", "sessionPath": "/s/left.jsonl",
                     "openedBySession": "/s/bot.jsonl"}, "window":"1"}
        ],
    }));
    let [child, run, orphan, handed, left] = observed.tabs.as_slice() else {
        panic!("five tabs")
    };
    assert!(child.auto_closable && child.agent_worker && !child.restored);
    assert_eq!(child.start_wait, Some(super::super::types::StartWait::Slow));
    assert!(!run.auto_closable && !run.agent_worker && !run.restored);
    assert_eq!(run.failure.as_deref(), Some("Exit 1"));
    assert!(!orphan.auto_closable && !orphan.agent_worker && !orphan.hidden);
    assert!(!handed.auto_closable && !handed.agent_worker);
    assert!(left.agent_worker && !left.auto_closable && !left.restored);
    assert_eq!(observed.parent_of("left"), None);
}
