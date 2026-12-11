//! Terminal targets need the live window and sidecar. Main either binds the local PTY in the same
//! tick as that lookup (so a release cannot overtake it), or returns the name of the paired host.
//! Which shells a tab offers needs no main (B3-37): the pool says whether the window's tab is a paired host's
//! (`fs::workspace`, main's `tabTarget(win, tab).device` before).
use crate::ipc::{Handled, IpcContext, port::IpcPort};
use crate::remote::devices::host_call;
use crate::server::{Fault, Registry};
use serde_json::{Value, json};

static PORT: IpcPort = IpcPort::new("terminal_unavailable", "Terminal service is not connected");

/// `SCRATCH_TERMINAL_TAB` (`src/shared/terminal-types.ts`): the window's quick terminal, kept by no session.
const SCRATCH: &str = "~scratch";

pub(super) fn register(registry: &mut Registry) {
    registry.add("terminal.ipcPort", |call| PORT.open_call(call));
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
        let answer = PORT
            .ask_value("bindLocal", ctx, vec![Value::from(tab), local])
            .await?
            .ok_or_else(invalid)?;
        if let Some(device) = answer.as_str() {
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
        Ok(Some(answer))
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

fn valid_page_operation(op: &Value) -> bool {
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
        assert_eq!(
            request(ctx, vec![json!("tab"), json!({"action":"list"})])
                .await
                .unwrap_err()
                .code,
            "terminal_unavailable"
        );
    }
}
