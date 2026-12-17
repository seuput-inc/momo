//! The desktop owns process-wide registries. Exercise them in an isolated copy
//! of this test process, with a real child speaking stock RPC on stdio.
use crate::ipc::{Caller, IpcContext};
use crate::server::{Call, Events, Scope};
use serde_json::{Value, json};
use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Command, time::Duration};

mod stock;

const OMP: &str = r#"#!/bin/sh
if [ "$1" = "--version" ]; then echo '19.2.0'; exit 0; fi
test -n "$MOMO_ACCOUNT_ID" || exit 21
case "$*" in *rpc-ui*gui-bridge*) ;; *) exit 22 ;; esac
echo '{"type":"ready","supportedProtocolVersions":[2],"maxFrameBytes":1048576,"maxReassembledFrameBytes":67108864}'
while IFS= read -r line; do
    id=$(printf '%s\n' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
    case "$line" in
        *'"type":"extension_ui_response"'*)
            case "$line" in *'"confirmed":true'*) ;; *) exit 24 ;; esac
            echo '{"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"Done"}]}}'
            echo '{"type":"agent_end","messages":[]}'
            echo '{"type":"session_settled"}'
            continue ;;
        *'"type":"host_tool_result"'*)
            case "$line" in *'"id":"call-1"'*) ;; *) exit 25 ;; esac
            case "$line" in *'"isError":false'*) ;; *) echo "$line" >&2; exit 27 ;; esac
            echo '{"type":"tool_execution_end","toolCallId":"t","toolName":"momo_sessions","result":{"content":[]}}'
            echo '{"type":"extension_ui_request","id":"question","method":"confirm","title":"Continue?"}'
            continue ;;
        *'"type":"set_event_filter"'*) case "$line" in *tool_execution_start*) filter=ok ;; esac ;;
        *'"type":"set_host_tools"'*) case "$line" in *gui_*) tools=ok ;; esac ;;
        *'"type":"get_state"'*)
            test "$filter:$tools" = ok:ok || exit 26
            printf '{"type":"response","id":"%s","command":"get_state","success":true,"data":{"sessionId":"chat"}}\n' "$id"
            continue ;;
        *'"message":"Keep running"'*)
            echo '{"type":"agent_start"}'
            printf '{"type":"response","id":"%s","command":"prompt","success":true,"data":{"agentInvoked":true}}\n' "$id"
            continue ;;
        *'"message":"Redirect now"'*)
            case "$line" in
                *'"type":"steer"'*) kind=steer ;;
                *'"type":"prompt"'*) case "$line" in *'"streamingBehavior":"steer"'*) kind=prompt ;; *) exit 29 ;; esac ;;
                *) exit 30 ;;
            esac
            printf '{"type":"response","id":"%s","command":"%s","success":true}\n' "$id" "$kind"
            continue ;;
        *'"type":"abort_and_restore_queue"'*)
            case "$line" in *'"origin":'*) exit 28 ;; esac
            echo '{"type":"agent_end","messages":[]}'
            echo '{"type":"session_settled"}'
            printf '{"type":"response","id":"%s","command":"abort_and_restore_queue","success":true,"data":{"steering":[{"text":"check"}],"followUp":[]}}\n' "$id"
            continue ;;
        *'"type":"prompt"'*)
            echo '{"type":"agent_start"}'
            echo '{"type":"tool_execution_start","toolCallId":"t","toolName":"momo_sessions","args":{}}'
            printf '{"type":"response","id":"%s","command":"prompt","success":true,"data":{"agentInvoked":true}}\n' "$id"
            echo '{"type":"host_tool_call","id":"call-1","toolName":"momo_sessions","arguments":{"scope":"app"}}'
            continue ;;
    esac
    printf '{"type":"response","id":"%s","success":true,"data":{}}\n' "$id"
done
"#;

#[test]
fn desktop_runs_a_chat_without_main() {
    isolated(false);
}

#[test]
#[ignore = "requires installed package omp and Bun on PATH"]
fn desktop_runs_stock_omp_without_main() {
    isolated(true);
}

fn isolated(stock: bool) {
    let home = tempfile::tempdir().unwrap();
    let fake = home.path().join("omp");
    fs::write(&fake, if stock { stock::LAUNCH } else { OMP }).unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o700)).unwrap();
    let mut cmd = Command::new(std::env::current_exe().unwrap());
    cmd.args([
        "--exact",
        "ipc::rpc::native_chat::isolated_desktop",
        "--nocapture",
    ])
    .current_dir(home.path())
    .env_clear()
    .env("PATH", "/bin:/usr/bin")
    .env("HOME", home.path())
    .env("MOMO_OMP", &fake)
    .env("MOMO_TEST_NATIVE_CHAT", home.path());
    if stock {
        stock::configure(&mut cmd, home.path());
    }
    let result = cmd.output().unwrap();
    let out = String::from_utf8_lossy(&result.stdout);
    assert!(
        result.status.success() && out.contains("1 passed"),
        "{out}\n{}",
        String::from_utf8_lossy(&result.stderr)
    );
}

#[tokio::test]
async fn isolated_desktop() {
    let Some(dir) = std::env::var_os("MOMO_TEST_NATIVE_CHAT") else {
        return;
    };
    tokio::time::timeout(Duration::from_secs(55), chat(Path::new(&dir)))
        .await
        .expect("native chat did not settle");
}

async fn chat(profile: &Path) {
    let stock = std::env::var_os("MOMO_TEST_STOCK").is_some();
    if stock {
        stock::serve(profile).await;
    }
    let registry = crate::server::registry();
    let (events, _keep, mut frames) = Events::capture();
    crate::pages::attach(events.clone());
    let call = |method: &'static str, params: Value| {
        let answer = registry.get(method).unwrap()(Call {
            events: events.clone(),
            params: serde_json::value::to_raw_value(&params).unwrap(),
            bin: None,
            scope: Scope::detached(),
        });
        async move {
            answer.await.unwrap_or_else(|e| panic!("{method}: {e:?}"));
        }
    };
    call(
        "ipc.start",
        json!({"policy":crate::ipc::test_policy(),"userData":profile,"windowCreates":true}),
    )
    .await;
    let account = crate::accounts::shared_registry().add_omp(crate::accounts::AddOmpRequest {
        label: "Test".into(),
        mode: crate::accounts::OmpAddMode::ExistingHost,
    });
    assert!(account.ok, "{:?}", account.error);
    call(
        "prefs.bind",
        json!({"prefsFile":profile.join("prefs.json"),"locale":"en"}),
    )
    .await;
    call(
        "stock.bind",
        json!({"bridgeDir":profile.join("gui-bridge")}),
    )
    .await;
    let tools = json!({"platform":if cfg!(target_os="macos"){"darwin"}else{"linux"},"arch":std::env::consts::ARCH,
        "appVersion":"0.1.0","toolsDir":profile.join("tools"),"userData":profile,"cwd":profile,"locale":"en",
        "builtinDir":profile.join("momo-builtin"),"automatic":false,"scheduled":{"omp":false,"cli":false,"ext":false}});
    call(
        "desktop.start",
        json!({"argv":[],"windows":[{"win":9,"cwd":profile,"streamsPaused":true}],"recovering":true,"tools":tools}),
    )
    .await;
    call("desktop.window", json!({"action":"ready"})).await;
    let page = || IpcContext {
        caller: Caller {
            key: "w9".into(),
            window: Some(9),
            conn_id: None,
            device_id: None,
            schedule_reservation_id: None,
            native_window: Some(true),
        },
        user_data: Some(profile.to_owned()),
    };
    let view = |visible: bool| {
        crate::ipc::tabs::ipc_set_view(page(), vec![json!({"windowVisible":visible})])
    };
    // The surviving document already acknowledged "hidden" on the old core. Only
    // its eventual show reaches this replacement, after the recovery snapshot.
    let show = tokio::spawn(view(true));
    let mut pending = std::collections::VecDeque::new();
    loop {
        let frame = frames.recv().await.unwrap();
        let header: Value = serde_json::from_slice(frame.parts().0).unwrap();
        if header["event"] == "port" && header["data"]["method"] == "win.facts" {
            call(
                "ports.answer",
                json!({"port":0,"ask":header["data"]["ask"],"ok":true,
                "value":{"visible":true,"minimized":false}}),
            )
            .await;
            break;
        }
        pending.push_back(frame);
    }
    assert_eq!(show.await.unwrap().unwrap(), Some(json!("restored")));
    let mut started = false;
    let mut answered = false;
    let mut seen = Vec::new();
    let mut done = false;
    let mut tool = false;
    let mut pauses = Vec::new();
    loop {
        let frame = match pending.pop_front() {
            Some(frame) => frame,
            None => frames.recv().await.unwrap(),
        };
        let (line, bin) = frame.parts();
        let header: Value = serde_json::from_slice(line).unwrap();
        if header["event"] == "desktop.snapshot" && header["data"]["win"] == 9 {
            pauses.push(header["data"]["streamsPaused"].clone());
        }
        if header["event"] != "page.push" {
            continue;
        }
        assert_eq!(header["data"]["win"], 9);
        let body: Value = serde_json::from_slice(bin.unwrap()).unwrap();
        let channel = header["data"]["ch"].as_str().unwrap();
        eprintln!("{channel} {}", body["status"]);
        match channel {
            "tab:status" if body["status"] == "error" || body["status"] == "restarting" => {
                panic!("startup failed: {body}")
            }
            "tab:status" if body["status"] == "ready" && !started => {
                started = true;
                let tabs = crate::pool::ipc_tabs_for_window(None, 9).await.unwrap();
                assert_eq!(tabs[0]["cwd"], json!(profile), "{tabs}");
                let pilot = super::ipc_command(
                    page(),
                    vec![json!({"command":{"type":"get_autopilot","id":"status"}})],
                )
                .await
                .unwrap()
                .unwrap();
                assert_eq!(pilot["success"], true, "{pilot}");
                assert_eq!(pilot["id"], "status");
                // Exercise the same pageGui path as a renderer, including a
                // window-scoped read and a checkout command on the active tab.
                for kind in ["get_desktop_slot", "get_git_status"] {
                    let answer = super::ipc_command(
                        page(),
                        vec![json!({"command":{"type":kind,"id":"read"}})],
                    )
                    .await
                    .unwrap()
                    .unwrap();
                    assert_eq!(answer["success"], true, "{answer}");
                    assert_eq!(answer["id"], "read");
                    assert_eq!(answer["command"], kind);
                    if kind == "get_desktop_slot" {
                        assert_eq!(answer["data"], json!({"holder":null,"queue":[]}));
                    }
                }
                // A shell line is the first input in the remote-devices flow.
                // No agent_start follows it, and switching tabs drops an unstarted tab.
                if !stock {
                    let tabs = crate::pool::ipc_tabs_for_window(None, 9).await.unwrap();
                    assert_eq!(tabs[0]["unstarted"], true, "{tabs}");
                    let line = super::ipc_command_for_tab(
                        page(),
                        vec![json!({"tabId":tabs[0]["tabId"],"command":{"type":"bash","command":"echo local"}})],
                    )
                    .await
                    .unwrap()
                    .unwrap();
                    assert_eq!(line["success"], true, "{line}");
                    let updated = crate::pool::ipc_tabs_for_window(None, 9).await.unwrap();
                    assert_eq!(updated[0]["tabId"], tabs[0]["tabId"]);
                    assert!(updated[0].get("unstarted").is_none(), "{updated}");
                    assert_eq!(updated[0]["placeholder"], false, "{updated}");
                }
                let reply = super::ipc_command(
                    page(),
                    vec![json!({"command":{"type":"prompt","message":"Hello","id":"p"}})],
                )
                .await
                .unwrap()
                .unwrap();
                assert_eq!(reply["success"], true, "{reply}");
                assert_eq!(reply["id"], "p");
            }
            "rpc:events" => {
                for event in body["payload"].as_array().unwrap() {
                    let ty = event["type"].as_str().unwrap();
                    if ty == "message_end" && event["message"]["role"] == "assistant" {
                        done = event["message"]["content"]
                            .as_array()
                            .is_some_and(|c| c.iter().any(|part| part["text"] == "Done"));
                    }
                    if ty == "tool_execution_end" && event["toolName"] == "ask" {
                        assert_ne!(event["isError"], true, "{event}");
                        assert!(event["result"].to_string().contains("Yes"), "{event}");
                    }
                    if ty == "tool_execution_end" && event["toolName"] == "momo_sessions" {
                        assert_ne!(event["isError"], true, "{event}");
                        tool = true;
                    }
                    seen.push(ty.to_owned());
                }
                if seen.iter().any(|s| s == "agent_end") {
                    break;
                }
            }
            "extension-ui:request"
                if body["request"]["id"] == "question"
                    || (stock
                        && matches!(body["request"]["method"].as_str(), Some("ask" | "form"))) =>
            {
                assert!(started && !answered);
                let open = super::ipc_extension_ui_open(page(), vec![])
                    .await
                    .unwrap()
                    .unwrap();
                let request = &body["request"];
                assert_eq!(open[0]["request"]["id"], request["id"], "{open}");
                let answer = if request["method"] == "form" {
                    json!({"type":"extension_ui_response","id":request["id"],"data":{"choice":"Yes"}})
                } else if stock {
                    json!({"type":"extension_ui_response","id":request["id"],"answers":[{"id":request["questions"][0]["id"],"selectedOptions":["Yes"]}]})
                } else {
                    json!({"type":"extension_ui_response","id":"question","confirmed":true})
                };
                assert!(
                    !crate::pool::ipc_answer(
                        None,
                        Some(10),
                        Some(body["tabId"].as_str().unwrap().into()),
                        answer.clone(),
                        false
                    )
                    .await
                    .unwrap()
                );
                assert!(
                    !crate::pool::ipc_answer(None, Some(10), None, answer.clone(), false)
                        .await
                        .unwrap()
                );
                super::ipc_extension_ui_respond(
                    page(),
                    vec![json!({"tabId":body["tabId"],"response":answer})],
                )
                .await
                .unwrap();
                answered = true;
            }
            _ => {}
        }
    }
    assert!(done && tool, "Missing tool or assistant answer: {seen:?}");
    pauses.dedup();
    assert_eq!(pauses, [true, false]);
    assert!(answered, "No blocking question: {seen:?}");
    if !stock {
        assert_eq!(
            seen,
            [
                "agent_start",
                "tool_execution_start",
                "tool_execution_end",
                "message_end",
                "agent_end"
            ]
        );
    }
    assert_eq!(
        super::ipc_extension_ui_open(page(), vec![])
            .await
            .unwrap()
            .unwrap(),
        json!([])
    );
    if !stock {
        // Both the active composer and a specific pane must stop the live
        // process and return its withdrawn queue to the caller.
        for explicit in [false, true] {
            let run = super::ipc_command(
                page(),
                vec![json!({"command":{"type":"prompt","message":"Keep running"}})],
            )
            .await
            .unwrap()
            .unwrap();
            assert_eq!(run["success"], true, "{run}");
            let tabs = crate::pool::ipc_tabs_for_window(None, 9).await.unwrap();
            assert_eq!(tabs[0]["status"], "running", "{tabs}");
            // The fake process never finishes this turn. Both local steer and
            // host-decided prompt must reach stock before Stop can release it.
            let steer = if explicit {
                super::ipc_command_for_tab(
                    page(),
                    vec![json!({"tabId":tabs[0]["tabId"],"command":{"type":"prompt","streamingBehavior":"steer","message":"Redirect now"}})],
                )
            } else {
                super::ipc_command(page(), vec![json!({"command":{"type":"steer","message":"Redirect now"}})])
            }
            .await
            .unwrap()
            .unwrap();
            assert_eq!(steer["command"], if explicit { "prompt" } else { "steer" });
            assert_eq!(steer["success"], true);
            let command =
                json!({"type":"abort_and_restore_queue","origin":{"surface":"stop-button"}});
            let stop = if explicit {
                super::ipc_command_for_tab(
                    page(),
                    vec![json!({"tabId":tabs[0]["tabId"],"command":command})],
                )
            } else {
                super::ipc_command(page(), vec![json!({"command":command})])
            }
            .await
            .unwrap()
            .unwrap();
            assert_eq!(stop["success"], true, "{stop}");
            assert_eq!(
                stop["data"],
                json!({"steering":[{"text":"check"}],"followUp":[]})
            );
            let after = crate::pool::ipc_tabs_for_window(None, 9).await.unwrap();
            assert_eq!(after[0]["status"], "ready", "{after}");
        }
        let log = fs::read_to_string(profile.join("logs/gui-runtime.jsonl")).unwrap();
        assert!(
            log.lines().any(|line| {
                let row: Value = serde_json::from_str(line).unwrap();
                row["source"] == "turn-stop"
                    && row["details"]["command"] == "abort_and_restore_queue"
                    && row["details"]["surface"] == "stop-button"
                    && row["details"]["by"] == "window"
            }),
            "{log}"
        );
        // A new hide on that generation must be recoverable even if the layout never changes.
        assert_eq!(view(false).await.unwrap(), Some(json!("hidden")));
        assert!(std::iter::from_fn(|| frames.try_recv().ok()).any(|frame| {
            let header: Value = serde_json::from_slice(frame.parts().0).unwrap();
            header["event"] == "desktop.snapshot"
                && header["data"] == json!({"win":9,"streamsPaused":true})
        }));
        // Bot deletion also has to close a chat that has no journal yet.
        // Use the desktop callback and wait for the actual process to exit.
        let control =
            crate::agentctl::service::instance(crate::agentctl::service::desktop::PORT).unwrap();
        let tabs = crate::pool::ipc_tabs_for_window(None, 9).await.unwrap();
        assert!(tabs[0]["sessionPath"].is_null(), "{tabs}");
        let tab = tabs[0]["tabId"].as_str().unwrap();
        control
            .host
            .cleanup_bot_session(tab, None, false)
            .await
            .unwrap();
        let after = crate::pool::ipc_tabs_for_window(None, 9).await.unwrap();
        assert_eq!(after, json!([]));
    }
    call(
        "desktop.window",
        json!({"action":"close","win":9,"quitting":true}),
    )
    .await;
    call("desktop.teardown", json!({})).await;
}
