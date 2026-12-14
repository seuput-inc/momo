//! #635: the workers of a bot chat that a paired device keeps on this computer (a hosted chat, in the host pool).
//! That pool has no page, so a close asked of a window reached nobody: a finished throwaway cross-review or a one-off
//! push stayed open as `✓ 대기` in the bot's Items for good, and its saved session with it. The control snapshot marks
//! every host-pool tab for core release (`desktop_control::snapshot`), the pool shows none of them as active or visible,
//! and the ordinary auto-close then retires such a worker whole, while what the person typed into, looks at, or left
//! unlanded or uncommitted stays.

use super::*;

/// The host pool's window as the control snapshot names it (`peer::HOST`, `i64::MIN`).
const HOST: &str = "-9223372036854775808";
/// The bot's home chat a paired device keeps on this computer.
const BOT: &str = "hosted-10";
/// The live case: a throwaway cross-review on OMP, its folder another worker's worktree (`worktree: false`).
const WORKER: &str = "15f440504e6ab184";
const SESSION: &str = "/accounts/omp/acc_1/sessions/--agent-15f43c45b3486791--/2026-12-14T09-09-00_01a273cb-f5ae-7553-af49-6ee3c3465117.jsonl";
const ANSWER: &str = "**판정: `APPROVE`**\n\n모든 재검증 항목을 완료했습니다.\n\nResult: ok";

/// The hosted bot chat (at work on other requests) and the one worker it opened; `fields` overrides the worker's.
fn hosted_family(fields: Value) -> Value {
    let mut worker = tab(
        WORKER,
        json!({
            "title": "#628 완료 커밋에 대한 읽기 전용 교차 리뷰",
            "sessionPath": SESSION,
            "backend": { "kind": "omp" },
            "cwd": "/Users/me/momo/workspaces/momo/agent-15f43c45b3486791",
            "autoClosable": true,
            "agentWorker": true,
            "lastRun": { "id": 1, "stopReason": "stop" },
            "closeTurn": { "pool": 1, "entry": 1, "turn": 1 },
            "webEdits": "unreported",
        }),
    );
    for (key, value) in fields.as_object().cloned().unwrap_or_default() {
        worker[key] = value;
    }
    let mut world = json!({
        "enabled": true,
        "tabs": [
            tab(BOT, json!({
                "title": "모모 home chat", "sessionPath": "/s/bot-home.jsonl", "cwd": "/bots/모모",
                "busy": true, "webEdits": "unreported"
            })),
            worker,
        ],
        "windowOf": {},
        "parents": {},
    });
    world["windowOf"][BOT] = json!(HOST);
    world["windowOf"][WORKER] = json!(HOST);
    world["parents"][WORKER] = json!({ "callerTabId": BOT });
    world
}

/// Every call main got of `method`.
fn calls(asked: &Asked, method: &str) -> Vec<Value> {
    asked
        .lock()
        .unwrap()
        .iter()
        .filter(|(name, _)| name == method)
        .map(|(_, args)| args.clone())
        .collect()
}

#[tokio::test]
async fn a_hosted_bot_chats_finished_one_off_workers_close_and_go_through_core_release() {
    // (case, worker fields, throwaway, retired)
    let cases = [
        // The live pattern: `throwaway: true`, `worktree: false`, its folder a reviewed worker's worktree.
        ("throwaway-review", json!({}), true, true),
        // A one-off without the flag (a `dev` push, a GLB copy, an unlinked review): its delivered result retires it.
        ("one-off", json!({}), false, true),
        // A one-off in a worktree of its own that landed clean: the worktree goes with it.
        (
            "one-off-landed",
            json!({ "worktree": worktree("momo/agent/agent-15f44a48f2eab189") }),
            false,
            true,
        ),
        // What must stay: the person typed into it, is looking at it, or its own branch is not landed or not clean.
        ("user-touched", json!({ "userTouched": true }), true, false),
        ("looked", json!({ "looked": true }), false, false),
        (
            "unmerged",
            json!({ "worktree": worktree("momo/agent/unmerged") }),
            false,
            false,
        ),
        // Landed, with files changed in its checkout since.
        (
            "dirty",
            json!({ "worktree": worktree("momo/agent/dirty") }),
            false,
            false,
        ),
        // Before #635 the snapshot named no release for it: the close asked a window that never answered.
        ("window-close", json!({ "webEdits": null }), true, false),
    ];
    for (case, fields, throwaway, retired) in cases {
        let world = hosted_family(fields);
        let (port, lines) = port_for(world.clone());
        let main = port.clone();
        let shown = Arc::new(Mutex::new(world));
        let asked = play_main(
            port.clone(),
            lines,
            main_of(move |method, args| match method {
                "command" if args["tabId"] == WORKER => match args["command"]["type"].as_str() {
                    Some("get_state") => Some(json!({
                        "success": true,
                        "data": { "isStreaming": false, "isSettled": true, "queuedMessageCount": 0 }
                    })),
                    Some("get_last_assistant_text") => {
                        Some(json!({ "success": true, "data": { "text": ANSWER } }))
                    }
                    // Stock omp has no `get_transcript_page`: the live tab's page cannot be read from here.
                    Some("get_transcript_page") => Some(json!({
                        "success": false, "error": "Unknown command: get_transcript_page"
                    })),
                    _ => Some(json!({ "success": false, "error": "Unknown command" })),
                },
                "release" => {
                    let mut next = shown.lock().unwrap();
                    next["tabs"]
                        .as_array_mut()
                        .unwrap()
                        .retain(|tab| tab["tabId"] != args["tabId"]);
                    crate::ports::apply_state(&main, 10, &next.to_string()).unwrap();
                    Some(json!(true))
                }
                "landing" => Some(json!({
                    "hasWork": true, "landed": case != "unmerged", "clean": case != "dirty"
                })),
                "removeSafeWorktree" => Some(json!({ "removal": "removed" })),
                "mail" => Some(json!(true)),
                _ => None,
            }),
        );
        let control = AgentControl::new(
            port,
            Caps::default(),
            &Files::default(),
            Tuning {
                auto_close_wait_ms: 100,
                ..Tuning::default()
            },
            system_clock(),
        )
        .unwrap();
        let seen = super::super::bots::worker_seen(&control.host.state().tabs[1], None, "", None);
        if throwaway {
            control.mem().throwaway.insert(WORKER.into());
        }
        // Its turn ended with a verdict and no report of its own: the first pass tells the bot, the next one, with
        // the bot still at work, counts that delivery as its collection.
        control.auto_close(BOT).await.unwrap();
        control.auto_close(BOT).await.unwrap();
        let mails = mails_to(&asked, BOT);
        let of_kind = |kind: &str| {
            mails
                .iter()
                .filter(|mail| mail["details"]["kind"] == kind)
                .collect::<Vec<_>>()
        };
        let done = of_kind("done");
        // A retired worker leaves its bot one quiet line saying it was deleted.
        let notes = of_kind("note");
        assert_eq!(notes.len(), usize::from(retired), "{case}: {notes:?}");
        assert_eq!(mails.len(), done.len() + notes.len(), "{case}: {mails:?}");
        let state = control.host.state();
        let row = super::super::bots::worker_json(&seen, &state.tabs, None);
        let released = calls(&asked, "release");
        let deleted = calls(&asked, "deleteStored");
        let window_close = calls(&asked, "view")
            .iter()
            .any(|args| args["event"]["how"] == "close");
        // The person's typing keeps even the report back; everything else told the bot its result once.
        assert_eq!(
            done.len(),
            usize::from(case != "user-touched"),
            "{case}: {done:?}"
        );
        // Its answer, with the git custody line of a worktree of its own after it.
        assert!(
            done.iter().all(|mail| mail["details"]["text"]
                .as_str()
                .is_some_and(|text| text.starts_with(ANSWER))),
            "{case}: {done:?}"
        );
        if retired {
            assert_eq!(row["state"], "closed", "{case}");
            assert_eq!(released.len(), 1, "{case}: {released:?}");
            assert_eq!(released[0]["tabId"], WORKER, "{case}");
            assert_eq!(released[0]["expectedTurn"]["turn"], 1, "{case}");
            assert!(!window_close, "{case}: a window close reaches nobody here");
            assert_eq!(deleted.len(), 1, "{case}: {deleted:?}");
            assert_eq!(deleted[0]["session"]["path"], SESSION, "{case}");
            assert_eq!(deleted[0]["onlyIfClosed"], true, "{case}");
            assert_eq!(
                calls(&asked, "removeSafeWorktree").len(),
                usize::from(case == "one-off-landed"),
                "{case}"
            );
        } else {
            assert_eq!(row["state"], "idle", "{case}: it stays as `✓ 대기`");
            assert!(released.is_empty(), "{case}: {released:?}");
            assert!(deleted.is_empty(), "{case}: {deleted:?}");
            assert!(calls(&asked, "removeSafeWorktree").is_empty(), "{case}");
            assert_eq!(window_close, case == "window-close", "{case}");
        }
        drop(state);
        control.host.port().close();
    }
}
