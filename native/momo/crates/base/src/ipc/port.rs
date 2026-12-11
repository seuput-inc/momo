//! Shared `CorePort` slot for page IPC domains whose live service still runs in Node main.

use crate::relock::Relock;
use std::sync::{Arc, Mutex};

use serde::Deserialize;
use serde_json::{Value, json};

use crate::ipc::{Handled, HandledBin, IpcContext};
use crate::ports::Port;
use crate::server::{Answer, Call, Fault, Reply};

#[derive(Deserialize)]
struct PortParams {
    port: u64,
}

/// Holds one live `CorePort` for a page IPC domain, replacing and closing any superseded port.
pub struct IpcPort {
    slot: Mutex<Option<Arc<Port<Value>>>>,
    unavailable_code: &'static str,
    unavailable_message: &'static str,
}

impl IpcPort {
    pub const fn new(unavailable_code: &'static str, unavailable_message: &'static str) -> Self {
        Self {
            slot: Mutex::new(None),
            unavailable_code,
            unavailable_message,
        }
    }

    /// Handles `<domain>.ipcPort { port }`, replacing and closing any previous port.
    pub fn open_call(&'static self, call: Call) -> Answer {
        Box::pin(async move {
            let PortParams { port } = call.params()?;
            // Main binds again on every `ready` of the core: the port it already holds here stays, and so do its asks.
            if self
                .slot
                .relock()
                .as_ref()
                .is_some_and(|open| open.id() == port && open.serves(&call.events))
            {
                return Reply::json(&Value::Null);
            }
            let opened = Port::open(&call.events, port, Value::Null)?;
            self.replace(Some(opened));
            Reply::json(&Value::Null)
        })
    }

    pub fn is_connected(&self) -> bool {
        self.slot.relock().is_some()
    }

    pub fn replace(&self, next: Option<Arc<Port<Value>>>) {
        let mut guard = self.slot.relock();
        let prev = match next {
            Some(port) => guard.replace(port),
            None => guard.take(),
        };
        drop(guard);
        if let Some(prev) = prev {
            prev.close();
        }
    }

    pub fn connected(&self) -> Result<Arc<Port<Value>>, Fault> {
        self.slot
            .relock()
            .clone()
            .ok_or_else(|| Fault::new(self.unavailable_code, self.unavailable_message))
    }

    /// Forwards `(ctx, args)` to `method` on the connected `CorePort`, returning `Some(value)`.
    pub fn ask_value(
        &'static self,
        method: &'static str,
        ctx: IpcContext,
        args: Vec<Value>,
    ) -> Handled {
        Box::pin(async move { Ok(Some(self.ask(method, ctx, args).await?)) })
    }

    /// Forwards `(ctx, args)` to `method` on the connected `CorePort`, returning `None` (void/undefined).
    pub fn ask_void(
        &'static self,
        method: &'static str,
        ctx: IpcContext,
        args: Vec<Value>,
    ) -> Handled {
        Box::pin(async move {
            let _ = self.ask(method, ctx, args).await?;
            Ok(None)
        })
    }

    /// Forwards `(ctx, args)` to `method` expecting `{"defined": false}` (JS `undefined` -> `None`) or
    /// `{"defined": true, "value": v}` (JS `v` -> `Some(v)`, preserving JSON `null`).
    pub fn ask_optional_value(
        &'static self,
        method: &'static str,
        ctx: IpcContext,
        args: Vec<Value>,
    ) -> Handled {
        Box::pin(async move {
            let val = self.ask(method, ctx, args).await?;
            if val.get("defined").and_then(Value::as_bool) == Some(false) {
                return Ok(None);
            }
            Ok(Some(val.get("value").cloned().unwrap_or(Value::Null)))
        })
    }

    /// Forwards `(ctx, args, bin)` to `method` on the connected `CorePort`, preserving raw binary tails both ways.
    pub fn ask_value_bin(
        &'static self,
        method: &'static str,
        ctx: IpcContext,
        args: Vec<Value>,
        bin: Option<Vec<u8>>,
    ) -> HandledBin {
        Box::pin(async move {
            let (val, reply_bin) = self.ask_bin(method, ctx, args, bin).await?;
            Ok((Some(val), reply_bin))
        })
    }

    /// Forwards `(ctx, args, bin)` to `method` on the connected `CorePort`, preserving raw binary request tails and
    /// returning `None` (void/undefined).
    pub fn ask_void_bin(
        &'static self,
        method: &'static str,
        ctx: IpcContext,
        args: Vec<Value>,
        bin: Option<Vec<u8>>,
    ) -> HandledBin {
        Box::pin(async move {
            let _ = self.ask_bin(method, ctx, args, bin).await?;
            Ok((None, None))
        })
    }

    /// Forwards `(ctx, args)` to `method` on the connected `CorePort`, returning its answer for the caller to finish.
    pub async fn ask(
        &self,
        method: &'static str,
        ctx: IpcContext,
        args: Vec<Value>,
    ) -> Result<Value, Fault> {
        let (val, _) = self.ask_bin(method, ctx, args, None).await?;
        Ok(val)
    }

    async fn ask_bin(
        &self,
        method: &'static str,
        ctx: IpcContext,
        args: Vec<Value>,
        bin: Option<Vec<u8>>,
    ) -> Result<(Value, Option<Vec<u8>>), Fault> {
        let port = self.connected()?;
        let mut caller = serde_json::Map::new();
        caller.insert("window".into(), json!(ctx.caller.window));
        caller.insert("connId".into(), json!(ctx.caller.conn_id));
        caller.insert("deviceId".into(), json!(ctx.caller.device_id));
        if let Some(ref id) = ctx.caller.schedule_reservation_id {
            caller.insert("scheduleReservationId".into(), json!(id));
        }
        if let Some(native) = ctx.caller.native_window {
            caller.insert("nativeWindow".into(), json!(native));
        }
        let (raw, reply_bin) = port
            .ask_raw_bin(
                method,
                &json!({
                    "args": args,
                    "caller": Value::Object(caller),
                }),
                bin,
            )
            .await?;
        let val: Value = serde_json::from_str(raw.get()).map_err(|error| {
            Fault::new("port_answer", format!("{method}: main answered {error}"))
        })?;
        Ok((val, reply_bin))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ipc::Caller;
    use crate::ports::{apply_answer, apply_answer_bin};
    use crate::server::Events;

    static TEST_PORT: IpcPort = IpcPort::new("test_unavailable", "Test port is not connected");

    fn ctx() -> IpcContext {
        IpcContext {
            caller: Caller {
                key: "w4".into(),
                window: Some(4),
                conn_id: None,
                device_id: None,
                schedule_reservation_id: None,
                native_window: None,
            },
            user_data: None,
        }
    }

    #[tokio::test]
    async fn replacing_port_closes_superseded_instance() {
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        TEST_PORT.replace(None);

        let (events, _tx, mut frames) = Events::capture();
        let first = Port::open(&events, 92_099, Value::Null).unwrap();
        let second = Port::open(&events, 92_100, Value::Null).unwrap();
        TEST_PORT.replace(Some(Arc::clone(&first)));
        TEST_PORT.replace(Some(Arc::clone(&second)));

        let stale_err = first
            .ask::<Value, _>("ping", &json!({}))
            .await
            .err()
            .unwrap();
        assert_eq!(stale_err.code.as_deref(), Some("port_closed"));

        let live = tokio::spawn(TEST_PORT.ask_value("ping", ctx(), vec![json!(1)]));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["port"], 92_100);
        assert!(
            parsed["data"]["args"]["caller"]
                .get("nativeWindow")
                .is_none()
        );
        apply_answer(&second, parsed["data"]["ask"].as_u64().unwrap(), Ok("2"));
        assert_eq!(live.await.unwrap().unwrap(), Some(json!(2)));

        let mut agent_ctx = ctx();
        agent_ctx.caller.native_window = Some(false);
        let agent = tokio::spawn(TEST_PORT.ask_value("ping", agent_ctx, vec![]));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["args"]["caller"]["nativeWindow"], false);
        apply_answer(&second, parsed["data"]["ask"].as_u64().unwrap(), Ok("3"));
        assert_eq!(agent.await.unwrap().unwrap(), Some(json!(3)));

        TEST_PORT.replace(None);
    }

    #[tokio::test]
    async fn ask_value_bin_forwards_request_and_reply_binary_tails() {
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        TEST_PORT.replace(None);

        let (events, _tx, mut frames) = Events::capture();
        let port = Port::open(&events, 92_101, Value::Null).unwrap();
        TEST_PORT.replace(Some(Arc::clone(&port)));

        let call = tokio::spawn(TEST_PORT.ask_value_bin(
            "upload",
            ctx(),
            vec![json!({"name": "a.bin", "data": {"$binRef": [0, 3]}})],
            Some(vec![10, 20, 30]),
        ));
        let frame = frames.recv().await.unwrap();
        let (head, bin) = frame.parts();
        let parsed: Value = serde_json::from_slice(head).unwrap();
        assert_eq!(parsed["data"]["method"], "upload");
        assert_eq!(bin, Some(&[10u8, 20, 30][..]));
        apply_answer_bin(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok((
                r#"{"ok":true,"data":{"$binRef":[0,2]}}"#,
                Some(vec![99, 100]),
            )),
        );
        assert_eq!(
            call.await.unwrap().unwrap(),
            (
                Some(json!({"ok": true, "data": {"$binRef": [0, 2]}})),
                Some(vec![99, 100])
            )
        );

        TEST_PORT.replace(None);
    }

    #[tokio::test]
    async fn ask_optional_value_preserves_undefined_null_and_values() {
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        TEST_PORT.replace(None);

        let (events, _tx, mut frames) = Events::capture();
        let port = Port::open(&events, 92_102, Value::Null).unwrap();
        TEST_PORT.replace(Some(Arc::clone(&port)));

        for (reply_json, expected) in [
            (r#"{"defined":false}"#, None),
            (r#"{"defined":true,"value":null}"#, Some(Value::Null)),
            (r#"{"defined":true,"value":42}"#, Some(json!(42))),
        ] {
            let call = tokio::spawn(TEST_PORT.ask_optional_value("get", ctx(), vec![]));
            let frame = frames.recv().await.unwrap();
            let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
            assert_eq!(parsed["data"]["method"], "get");
            apply_answer(
                &port,
                parsed["data"]["ask"].as_u64().unwrap(),
                Ok(reply_json),
            );
            assert_eq!(call.await.unwrap().unwrap(), expected);
        }

        TEST_PORT.replace(None);
    }

    #[tokio::test]
    async fn ask_void_bin_forwards_request_binary_tail_and_returns_none() {
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        TEST_PORT.replace(None);

        let (events, _tx, mut frames) = Events::capture();
        let port = Port::open(&events, 92_103, Value::Null).unwrap();
        TEST_PORT.replace(Some(Arc::clone(&port)));

        let call = tokio::spawn(TEST_PORT.ask_void_bin(
            "set",
            ctx(),
            vec![json!({"key": "k", "value": {"$binRef": [0, 3]}})],
            Some(vec![4, 5, 6]),
        ));
        let frame = frames.recv().await.unwrap();
        let (head, bin) = frame.parts();
        let parsed: Value = serde_json::from_slice(head).unwrap();
        assert_eq!(parsed["data"]["method"], "set");
        assert_eq!(bin, Some(&[4u8, 5, 6][..]));
        apply_answer(&port, parsed["data"]["ask"].as_u64().unwrap(), Ok("null"));
        assert_eq!(call.await.unwrap().unwrap(), (None, None));

        TEST_PORT.replace(None);
    }
}
