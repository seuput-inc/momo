//! The Preview channels the core answers without main (B3-33, #414): a person's "Open in Preview" (`preview:open-file`)
//! and the persistent profiles' changes (`preview:profiles`).
//!
//! - **`preview:open-file`.** The calling window (`local_read_window`, main's `callerFromCorePort` window) must show the
//!   tab, and the tab must be this computer's (`pool::ipc_workspace`, the pool's own cwd since #400). The file opens as
//!   a visual of the tab through the agent's own `open` (`momo_base::visuals::open_file`, `visual.tool`'s checks,
//!   limits and line of opens), and the window hears `preview:visual` through the core's page pushes
//!   (`crate::pages::send`: a desktop window's outbox in the shell, a paired page through the router), as main's
//!   `webContents.send` did. Was main's `preview.ipcPort` `openFile`.
//! - **`preview:profiles`.** The service checks the caller and the request (`browsing::profiles_checked`) and a `list`
//!   is its read of the shell's list. `create`, `delete`, `pickExtension` (the folder dialog over the asking window, then the
//!   shell's check and copy), `addExtension`, `discardExtension` and `revokeExtension` are one ask each on the shell's
//!   port (`tauri-shell/src/preview/profiles.rs` `core_ask`), answered on the shell's Preview queue as main's
//!   `previewProfile.*` calls are; the changed list is then read as a `list` is (the shell writes it before it
//!   answers). Before deletion the core also asks main to close its logical tabs in the profile.

use serde_json::{Value, json};

use super::{Handled, IpcContext, local_read_window, shell_request};
use crate::browsing;
use crate::ipc::fs::Workspace;
use crate::server::Fault;

/// `PREVIEW_VISUAL` (`src/shared/preview.ts`): the tab's window opens the visual (it shows when the tab is in front).
const PREVIEW_VISUAL: &str = "preview:visual";
const NOT_LOCAL: &str = "Only a tab on this computer shows its files in the Preview";

fn invalid_file() -> Fault {
    Fault::new("invalid_params", "Invalid file")
}

fn user_data(ctx: &IpcContext) -> Result<std::path::PathBuf, Fault> {
    ctx.user_data
        .clone()
        .ok_or_else(|| Fault::new("internal", "momo-core IPC started without userData"))
}

/// Direct core IPC `preview:open-file` `[tabId, file]`.
pub(super) fn ipc_open_file(ctx: IpcContext, args: Vec<Value>) -> Handled {
    let checked = browsing::open_file_args(&args);
    Box::pin(async move {
        let (tab, file) = checked?;
        let win = local_read_window(&ctx).ok_or_else(invalid_file)?;
        let Workspace::Local(Some(cwd)) =
            crate::pool::ipc_workspace(win, Some(tab.clone())).await?
        else {
            return Err(Fault::new("forbidden", NOT_LOCAL));
        };
        let dir = user_data(&ctx)?.join("visuals");
        let visual = momo_base::visuals::open_file(dir, tab.clone(), cwd, &file)
            .await?
            .map_err(|text| Fault::new("invalid_params", text))?;
        crate::pages::send(
            &[win],
            PREVIEW_VISUAL,
            &json!({ "tabId": tab, "visualId": visual }),
        );
        Ok(None)
    })
}

/// The shell's ask for a checked profile change: its method and arguments.
fn shell_change(request: &Value, wc: i64) -> Option<(&'static str, Value)> {
    let field = |key: &str| request[key].clone();
    Some(match request["action"].as_str()? {
        "create" => ("previewProfile.create", json!({ "name": field("name") })),
        "delete" => ("previewProfile.delete", json!({ "id": field("id") })),
        "pickExtension" => (
            "previewProfile.pickExtension",
            json!({ "profile": field("profile"), "wc": wc }),
        ),
        "addExtension" => (
            "previewProfile.commitExtension",
            json!({ "profile": field("profile"), "token": field("token"), "consent": field("consent") }),
        ),
        "discardExtension" => (
            "previewProfile.discardExtension",
            json!({ "profile": field("profile"), "token": field("token") }),
        ),
        "revokeExtension" => (
            "previewProfile.revokeExtension",
            json!({ "profile": field("profile"), "key": field("key") }),
        ),
        _ => return None,
    })
}

/// Direct core IPC `preview:profiles`.
pub(super) fn ipc_profiles(ctx: IpcContext, args: Vec<Value>) -> Handled {
    let checked = browsing::profiles_checked(&ctx, &args);
    Box::pin(async move {
        let request = checked?;
        if request["action"] == "list" {
            return browsing::profiles_list(&ctx).await.map(Some);
        }
        // `profiles_checked` held the caller to this computer's own window: a positive webContents id.
        let wc = ctx.caller.window.unwrap_or_default();
        let (method, ask) = shell_change(&request, wc)
            .ok_or_else(|| Fault::new("invalid_params", "Invalid Preview profiles request"))?;
        let _deleting = if request["action"] == "delete" {
            let guard = browsing::PROFILE_TABS.write().await;
            browsing::close_profile_tabs(ctx.clone(), request["id"].clone()).await?;
            Some(guard)
        } else {
            None
        };
        if request["action"] == "pickExtension" {
            // No folder dialog for a profile that is not there; a cancelled dialog is null, else the review.
            browsing::profile_ref(&ctx, &request["profile"]).await?;
            return shell_request::<Value>(method, &ask).await.map(Some);
        }
        shell_request::<Value>(method, &ask).await?;
        browsing::profiles_list(&ctx).await.map(Some)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ipc::Caller;
    use crate::server::Events;

    const WORK: &str = "0123456789abcdef0123456789abcdef";
    const TOKEN: &str = "abcdefabcdefabcdefabcdefabcdefab";

    fn own_window(user_data: Option<&std::path::Path>) -> IpcContext {
        IpcContext {
            caller: Caller {
                key: "w5".into(),
                window: Some(5),
                conn_id: None,
                device_id: None,
                schedule_reservation_id: None,
                native_window: None,
            },
            user_data: user_data.map(std::path::Path::to_path_buf),
        }
    }

    #[test]
    fn each_change_is_the_shells_own_call() {
        let cases = [
            (
                json!({"action": "create", "name": "Work"}),
                Some(("previewProfile.create", json!({"name": "Work"}))),
            ),
            (
                json!({"action": "pickExtension", "profile": WORK}),
                Some((
                    "previewProfile.pickExtension",
                    json!({"profile": WORK, "wc": 5}),
                )),
            ),
            (
                json!({"action": "addExtension", "profile": WORK, "token": TOKEN, "consent": true}),
                Some((
                    "previewProfile.commitExtension",
                    json!({"profile": WORK, "token": TOKEN, "consent": true}),
                )),
            ),
            (
                json!({"action": "discardExtension", "profile": WORK, "token": TOKEN}),
                Some((
                    "previewProfile.discardExtension",
                    json!({"profile": WORK, "token": TOKEN}),
                )),
            ),
            (
                json!({"action": "revokeExtension", "profile": WORK, "key": TOKEN}),
                Some((
                    "previewProfile.revokeExtension",
                    json!({"profile": WORK, "key": TOKEN}),
                )),
            ),
            (
                json!({"action": "delete", "id": WORK}),
                Some(("previewProfile.delete", json!({"id": WORK}))),
            ),
            (json!({"action": "list"}), None),
        ];
        for (request, expected) in cases {
            assert_eq!(shell_change(&request, 5), expected, "{request}");
        }
    }

    #[tokio::test]
    async fn profile_changes_ask_the_shell_and_answer_the_changed_list() {
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        let user_data = tempfile::tempdir().unwrap();
        std::fs::create_dir(user_data.path().join("preview-profiles")).unwrap();
        let registry = user_data.path().join("preview-profiles/profiles.json");
        std::fs::write(
            &registry,
            json!({"version": 1, "profiles": [
                {"id": WORK, "name": "Work", "created": 1, "deleting": false, "extensions": []},
            ]})
            .to_string(),
        )
        .unwrap();
        let (shell, _out, mut frames) = Events::capture();
        crate::ipc::windows::SHELL.send_replace(None);

        // No shell: the change fails at once and nothing is asked.
        let fault = ipc_profiles(
            own_window(Some(user_data.path())),
            vec![json!({"action": "create", "name": "Home"})],
        )
        .await
        .unwrap_err();
        assert_eq!(fault.code, "shell_unavailable");

        crate::ipc::windows::attach(&shell).unwrap();
        let port = crate::ipc::windows::SHELL.borrow().clone().unwrap();
        async fn next_ask(
            frames: &mut tokio::sync::mpsc::UnboundedReceiver<crate::wire::Frame>,
            method: &str,
            args: Value,
        ) -> u64 {
            let frame = frames.recv().await.unwrap();
            let request: Value = serde_json::from_slice(frame.parts().0).unwrap();
            assert_eq!(request["event"], "port");
            assert_eq!(request["data"]["method"], method);
            assert_eq!(request["data"]["args"], args);
            request["data"]["ask"].as_u64().unwrap()
        }

        // A create: the shell's call, then the list the shell wrote.
        let created = tokio::spawn(ipc_profiles(
            own_window(Some(user_data.path())),
            vec![json!({"action": "create", "name": " Home "})],
        ));
        let ask = next_ask(
            &mut frames,
            "previewProfile.create",
            json!({"name": "Home"}),
        )
        .await;
        std::fs::write(
            &registry,
            json!({"version": 1, "profiles": [
                {"id": WORK, "name": "Work", "created": 1, "deleting": false, "extensions": []},
                {"id": TOKEN, "name": "Home", "created": 2, "deleting": false, "extensions": []},
            ]})
            .to_string(),
        )
        .unwrap();
        crate::ports::apply_answer(&port, ask, Ok(r#"{"profile":{}}"#));
        let listed = created.await.unwrap().unwrap().unwrap();
        assert_eq!(listed[1]["name"], "Home");

        // A pick for a listed profile: the shell's dialog over the asking page, its review the answer.
        let picked = tokio::spawn(ipc_profiles(
            own_window(Some(user_data.path())),
            vec![json!({"action": "pickExtension", "profile": WORK})],
        ));
        let ask = next_ask(
            &mut frames,
            "previewProfile.pickExtension",
            json!({"profile": WORK, "wc": 5}),
        )
        .await;
        crate::ports::apply_answer(&port, ask, Ok("null"));
        assert_eq!(picked.await.unwrap().unwrap(), Some(Value::Null));

        // A pick for a profile not listed shows no dialog.
        let fault = ipc_profiles(
            own_window(Some(user_data.path())),
            vec![json!({"action": "pickExtension", "profile": "cccccccccccccccccccccccccccccccc"})],
        )
        .await
        .unwrap_err();
        assert_eq!(fault.message, "Unknown Preview profile");

        // Both owners take part in deletion. A failed close must end the request before any shell mutation.
        let (main, _main_out, mut main_frames) = Events::capture();
        let mut methods = crate::server::Registry::default();
        browsing::register(&mut methods);
        crate::ports::register(&mut methods);
        let main_call = |method, params: Value| {
            methods.get(method).unwrap()(crate::server::Call {
                params: serde_json::value::to_raw_value(&params).unwrap(),
                bin: None,
                scope: crate::server::Scope::detached(),
                events: main.clone(),
            })
        };
        let main_port = 93_104;
        main_call("preview.hostIpcPort", json!({"port": main_port}))
            .await
            .unwrap();
        for closed in [false, true] {
            let deleting = tokio::spawn(ipc_profiles(
                own_window(Some(user_data.path())),
                vec![json!({"action": "delete", "id": WORK})],
            ));
            let frame = main_frames.recv().await.unwrap();
            let close: Value = serde_json::from_slice(frame.parts().0).unwrap();
            assert_eq!(close["data"]["method"], "closeProfileTabs");
            assert_eq!(close["data"]["args"]["args"], json!([WORK]));
            assert!(frames.try_recv().is_err());
            main_call(
                "ports.answer",
                json!({"port": main_port, "ask": close["data"]["ask"], "ok": closed, "message": "close failed"}),
            )
            .await
            .unwrap();
            if !closed {
                assert_eq!(deleting.await.unwrap().unwrap_err().message, "close failed");
                assert!(frames.try_recv().is_err());
                continue;
            }
            let ask = next_ask(&mut frames, "previewProfile.delete", json!({"id": WORK})).await;
            assert!(browsing::PROFILE_TABS.try_read().is_err());
            let opening = tokio::spawn(browsing::ipc_command(
                own_window(Some(user_data.path())),
                vec![json!({"action": "newTab", "profile": WORK})],
            ));
            std::fs::write(&registry, r#"{"version":1,"profiles":[]}"#).unwrap();
            crate::ports::apply_answer(&port, ask, Ok("{}"));
            assert_eq!(deleting.await.unwrap().unwrap(), Some(json!([])));
            assert_eq!(
                opening.await.unwrap().unwrap_err().message,
                "Unknown Preview profile"
            );
            assert!(main_frames.try_recv().is_err());
        }
        main_call("ports.close", json!({"port": main_port}))
            .await
            .unwrap();

        // The shell's refusal is the page's.
        let revoked = tokio::spawn(ipc_profiles(
            own_window(Some(user_data.path())),
            vec![json!({"action": "revokeExtension", "profile": WORK, "key": TOKEN})],
        ));
        let ask = next_ask(
            &mut frames,
            "previewProfile.revokeExtension",
            json!({"profile": WORK, "key": TOKEN}),
        )
        .await;
        crate::ports::apply_answer(&port, ask, Err(("unknown extension", Some("invalid"))));
        assert!(revoked.await.unwrap().is_err());

        // A paired page never reaches the shell.
        let mut paired = own_window(Some(user_data.path()));
        paired.caller.conn_id = Some("9".into());
        let fault = ipc_profiles(paired, vec![json!({"action": "create", "name": "X"})])
            .await
            .unwrap_err();
        assert_eq!(fault.code, "forbidden");
        assert!(frames.try_recv().is_err());
        crate::ipc::windows::SHELL.send_replace(None);
    }

    #[tokio::test]
    async fn open_file_refuses_before_any_open() {
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        let user_data = tempfile::tempdir().unwrap();
        // Malformed arguments, and a caller with no window of its own.
        for args in [vec![], vec![json!(""), json!("index.html")]] {
            let fault = ipc_open_file(own_window(Some(user_data.path())), args)
                .await
                .unwrap_err();
            assert_eq!(fault.message, "Invalid file");
        }
        let mut no_window = own_window(Some(user_data.path()));
        no_window.caller.window = None;
        let fault = ipc_open_file(no_window, vec![json!("tab-1"), json!("index.html")])
            .await
            .unwrap_err();
        assert_eq!(fault.message, "Invalid file");
        assert!(!user_data.path().join("visuals").exists());
    }
}
