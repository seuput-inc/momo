//! The Terminal panel's page calls (B3-41: no `terminal.ipcPort` left in main). A tab's terminals are its owner window's
//! and run on the computer the tab runs on: a paired host's tab sends the call over the link, this computer's binds its
//! owner and asks the terminals worker (`crate::terminal`). The pool tells this module when a tab is released or a
//! window closes (`tab_released`, `window_closed`), which ends their terminals.
use std::collections::BTreeMap;
use std::path::PathBuf;

use crate::ipc::{Handled, IpcContext};
use crate::remote::devices::host_call;
use crate::server::{Fault, Registry, Reply};
use serde::Deserialize;
use serde_json::{Map, Value, json};

/// `SCRATCH_TERMINAL_TAB` (`src/shared/terminal-types.ts`): the window's quick terminal, in the home folder, kept by
/// no session.
const SCRATCH: &str = "~scratch";

/// What the pool says of the tab a terminal call names (`pool::terminal_target`).
pub(crate) struct TabTarget {
    pub tab: String,
    pub device: Option<String>,
    /// The window that owns the tab, which keys its terminals whichever window shows it.
    pub owner_win: i64,
    pub session_file: Option<String>,
    /// This computer's tab's folder ("" for a paired host's).
    pub cwd: String,
}

/// `terminalOwnerKey`.
fn owner_key(win: i64, tab: &str) -> String {
    format!("{win}:{tab}")
}

/// The pool released `tab` (closed, or its window closed): its terminals end, whichever window owned them.
pub(crate) fn tab_released(tab: &str) {
    super::fs::tab_released(tab);
    let suffix = format!(":{tab}");
    crate::terminal::local().release(|owner| owner.ends_with(&suffix));
}

/// Window `win` closed: its quick terminal and any tab terminals it still owned end, and its Logs panel's live lines
/// stop.
pub(crate) fn window_closed(win: i64) {
    super::fs::window_closed(win);
    crate::logs::window_closed(win);
    let prefix = format!("{win}:");
    crate::terminal::local().release(|owner| owner.starts_with(&prefix));
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HistoryParams {
    user_data: Option<PathBuf>,
    #[serde(default)]
    notices: BTreeMap<String, String>,
    /// The language main falls back to when the preference names none (the system locale's).
    #[serde(default)]
    language: String,
}

pub(super) fn register(registry: &mut Registry) {
    // Main's `configureTerminalHistory`, again on every core it starts.
    registry.add("terminal.history", |call| {
        let configured = call.params::<HistoryParams>().map(|params| {
            crate::terminal::local().configure(params.user_data.map(|user_data| {
                let prefs = user_data.join("prefs.json").to_string_lossy().into_owned();
                crate::terminal::History {
                    user_data,
                    notice: Box::new(move || {
                        let chosen = crate::prefs::get(&prefs, "language")
                            .ok()
                            .flatten()
                            .and_then(|v| v.as_str().map(str::to_owned))
                            .filter(|lang| params.notices.contains_key(lang))
                            .unwrap_or_else(|| params.language.clone());
                        params
                            .notices
                            .get(&chosen)
                            .or_else(|| params.notices.get("en"))
                            .cloned()
                            .unwrap_or_default()
                    }),
                }
            }));
        });
        Box::pin(async move {
            configured?;
            Reply::json(&())
        })
    });
    registry.add("terminal.saveForQuit", |_| {
        Box::pin(async {
            crate::terminal::local().save_for_quit().await;
            Reply::json(&())
        })
    });
    // The owners whose terminals run on this computer now (main's cleanup facts, `momo terminal`, `gui_terminal_read`).
    registry.add("terminal.localOwners", |_| {
        Box::pin(async { Reply::json(&crate::terminal::local().owners()) })
    });
}

async fn target(ctx: &IpcContext, tab: &str) -> Result<Option<TabTarget>, Fault> {
    // As in `fs::workspace`, a paired connection cannot select a native window.
    let Some(win) = ctx.caller.window.filter(|win| {
        *win != 0
            && (*win < 0 || ctx.caller.conn_id.is_none() || ctx.caller.native_window == Some(false))
    }) else {
        return Ok(None);
    };
    crate::pool::terminal_target(win, tab.to_owned()).await
}

pub(super) fn shells(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        // The quick terminal is this computer's own; an unknown tab, too, as main's lookup found no device for it.
        if let Some(tab) = args
            .first()
            .and_then(Value::as_str)
            .filter(|tab| *tab != SCRATCH)
            && let super::fs::Workspace::Remote { device, .. } =
                super::fs::workspace(&ctx, Some(tab)).await?
        {
            return Ok(Some(
                host_call::request(&device, "terminal.shells", json!({}), None).await?,
            ));
        }
        Ok(Some(crate::stock::terminal_shells().await?))
    })
}

fn invalid() -> Fault {
    Fault::new("port_error", "Invalid terminal operation")
}

/// Every terminal is told where the control socket is, a phone page's tab's too, as its omp is (`controlEnv`).
pub(crate) fn control_env() -> Map<String, Value> {
    let name = if cfg!(windows) { "momo.exe" } else { "momo" };
    let cli = std::env::current_exe()
        .ok()
        .and_then(|exe| Some(exe.parent()?.join(name)))
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_else(|| name.to_owned());
    crate::control::spawn_env(cli)
        .into_iter()
        .map(|(key, value)| (key.to_owned(), Value::from(value)))
        .collect()
}

pub(super) fn request(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let op = args
            .get(1)
            .filter(|op| valid_page_operation(op))
            .ok_or_else(invalid)?;
        let tab = args
            .first()
            .and_then(Value::as_str)
            .ok_or_else(|| Fault::new("port_error", "Terminal tab not found"))?;
        // Only a local web viewport gets the implicit output budget. A paired host gets the original operation.
        let mut local = op.clone();
        if ctx.caller.window.is_some_and(|id| id < 0) && op["action"] == "list" {
            let fields = local.as_object_mut().unwrap();
            fields.entry("waitMs").or_insert(0.into());
            if let Field::Integer(range) = &OPERATIONS.fields["budget"] {
                fields.entry("budget").or_insert(range.max.into());
            }
        }
        let viewer = ctx.caller.window.unwrap_or(0);
        let found = if tab == SCRATCH {
            None
        } else {
            Some(
                target(&ctx, tab)
                    .await?
                    .ok_or_else(|| Fault::new("port_error", "Terminal tab not found"))?,
            )
        };
        // The host owns the PTYs of its tabs and disposes them with the tab; its saved SSH hosts are not this computer's.
        if let Some(device) = found.as_ref().and_then(|t| t.device.as_deref()) {
            if op["action"] == "create" && op.get("ssh").is_some() {
                return Err(invalid());
            }
            return Ok(Some(
                host_call::request(
                    device,
                    "terminal.request",
                    json!({"rtab": tab, "operation": op}),
                    None,
                )
                .await?,
            ));
        }
        let (owner, cwd, session) = match found {
            Some(t) => (
                owner_key(t.owner_win, &t.tab),
                t.cwd,
                Some(t.session_file.unwrap_or_default()),
            ),
            None => (
                owner_key(viewer, tab),
                std::env::home_dir()
                    .map(|home| home.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                None,
            ),
        };
        let terminals = crate::terminal::local();
        // Bound before anything awaits: a release from now on wins over this request.
        let binding = terminals.bind(&owner);
        // A saved SSH host's terminal runs its `ssh` (Settings › SSH, the core's checked arguments) in place of a shell.
        if op["action"] == "create"
            && let Some(ssh) = local.as_object_mut().and_then(|op| op.remove("ssh"))
        {
            let program = crate::ssh::terminal_program(&ssh).await?;
            local["program"] = json!({"path": program.bin, "args": program.args});
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64);
        let local_terminal = crate::terminal::Local {
            owner,
            cwd,
            session,
            env: control_env(),
            viewer,
        };
        Ok(Some(
            terminals
                .request(local_terminal, local, binding, now)
                .await?,
        ))
    })
}

#[derive(serde::Deserialize)]
struct Range {
    min: u64,
    max: u64,
}

impl Range {
    fn contains(&self, value: f64) -> bool {
        value.fract() == 0.0 && value >= self.min as f64 && value <= self.max as f64
    }
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
enum Field {
    String,
    Integer(Range),
    Text(Range),
    Object,
    Offsets,
    TrustedProgram,
}

impl Field {
    fn allows_page(&self, v: &Value) -> bool {
        match self {
            Self::String => v.is_string(),
            Self::Integer(range) => v.as_f64().is_some_and(|n| range.contains(n)),
            Self::Text(range) => v
                .as_str()
                .is_some_and(|s| range.contains(s.encode_utf16().count() as f64)),
            Self::Object => v.is_object() || v.is_array(),
            Self::Offsets => {
                let offset = |v: &Value| {
                    v.as_f64().is_some_and(|n| {
                        n.fract() == 0.0 && (0.0..9_007_199_254_740_992.0).contains(&n)
                    })
                };
                match v {
                    Value::Object(m) => m.values().all(offset),
                    Value::Array(a) => a.iter().all(offset),
                    _ => false,
                }
            }
            Self::TrustedProgram => false,
        }
    }
}

/// The same contract as the still synchronous admission on a paired host (terminal/requests.ts).
#[derive(serde::Deserialize)]
struct Operations {
    actions: std::collections::HashMap<String, Vec<String>>,
    fields: std::collections::HashMap<String, Field>,
}
static OPERATIONS: std::sync::LazyLock<Operations> = std::sync::LazyLock::new(|| {
    serde_json::from_str(include_str!("terminal-operations.json"))
        .expect("terminal operations schema")
});

pub(crate) fn valid_page_operation(op: &Value) -> bool {
    op["action"]
        .as_str()
        .and_then(|action| OPERATIONS.actions.get(action))
        .is_some_and(|fields| {
            fields.iter().all(|field| {
                let optional = field.strip_prefix('?');
                let key = optional.unwrap_or(field);
                match op.get(key) {
                    Some(value) => OPERATIONS.fields[key].allows_page(value),
                    None => optional.is_some(),
                }
            })
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn local_shells_and_invalid_requests_need_no_main_port() {
        let ctx = IpcContext {
            user_data: None,
            caller: serde_json::from_value(json!({"key":"w1","window":1,"connId":null})).unwrap(),
        };
        // No tab, the quick terminal, or a tab the pool does not know: this computer's shells, main never asked.
        for args in [vec![], vec![json!(SCRATCH)], vec![json!("tab")]] {
            assert!(
                shells(ctx.clone(), args)
                    .await
                    .unwrap()
                    .unwrap()
                    .as_array()
                    .is_some_and(|s| !s.is_empty())
            );
        }
        for op in [
            json!({"action":"create","rows":24,"cols":80,"program":{}}),
            json!({"action":"list","budget":65537}),
        ] {
            assert_eq!(
                request(ctx.clone(), vec![json!("tab"), op])
                    .await
                    .unwrap_err()
                    .message,
                "Invalid terminal operation"
            );
        }
        // No pool knows the tab: nothing is bound for it.
        assert_eq!(
            request(ctx.clone(), vec![json!("tab"), json!({"action":"list"})])
                .await
                .unwrap_err()
                .message,
            "Terminal tab not found"
        );
        assert!(
            !crate::terminal::local()
                .owners()
                .contains(&"1:tab".to_owned())
        );
        // The quick terminal is the window's own; without a bound worker host it is unavailable, and the window's
        // close lets its binding go.
        assert_eq!(
            request(ctx, vec![json!(SCRATCH), json!({"action":"list"})])
                .await
                .unwrap_err()
                .code,
            "terminal_unavailable"
        );
        assert!(
            crate::terminal::local()
                .owners()
                .contains(&"1:~scratch".to_owned())
        );
        window_closed(1);
        assert!(
            !crate::terminal::local()
                .owners()
                .contains(&"1:~scratch".to_owned())
        );
    }

    /// A window that closes with its Logs panel open follows the live lines no more; another window still does.
    #[tokio::test]
    async fn a_closed_window_stops_following_the_log_lines() {
        // The followers are the process's; `hub::desktop`'s log test reads them under the same lock.
        let _lock = crate::ipc::TEST_LOCK.lock().await;
        let follow = |win: i64| {
            let ctx = IpcContext {
                caller: crate::ipc::Caller {
                    key: format!("w{win}"),
                    window: Some(win),
                    conn_id: None,
                    device_id: None,
                    schedule_reservation_id: None,
                    native_window: None,
                },
                user_data: None,
            };
            crate::logs::ipc_snapshot(ctx, vec![json!({ "follow": true })])
        };
        follow(9_101).await.unwrap();
        follow(9_102).await.unwrap();
        window_closed(9_101);
        let left = crate::logs::followers(|_| false);
        assert!(!left.contains(&9_101), "{left:?}");
        assert!(left.contains(&9_102), "{left:?}");
        crate::logs::window_closed(9_102);
    }

    #[test]
    fn every_terminal_gets_the_cli_beside_the_core() {
        let env = control_env();
        let cli = env["MOMO_CLI_COMMAND"].as_str().unwrap();
        assert!(cli.ends_with(if cfg!(windows) { "momo.exe" } else { "momo" }));
    }
}
