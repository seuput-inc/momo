//! The core's pushes to every desktop window (`pages.broadcast {channel, data}`), sent on the connection of the
//! shell's last `ipc.start` (`client: "shell"`, `tauri-shell/src/core_ipc.rs`), which puts each into the outbox of
//! every live app document as main's `wc.send` did (`tauri-shell/src/page_push.rs` `core_broadcast`). A paired page
//! hears none of them: a channel served this way is desktop-only. Before a shell started the IPC, or after its
//! connection ended, a push goes nowhere and a page reads the state when it next asks.

use std::sync::{LazyLock, Mutex};

use serde_json::{Value, json};

use crate::relock::Relock;
use crate::server::Events;

static SHELL: LazyLock<Mutex<Option<Events>>> = LazyLock::new(Mutex::default);

/// The shell's connection, from its `ipc.start`: a later start (a reconnect) replaces an earlier one.
pub fn attach(events: Events) {
    *SHELL.relock() = Some(events);
}

/// `data` as `channel`'s one argument to every desktop window. Sent in the caller's order.
pub fn broadcast(channel: &str, data: Value) {
    if let Some(events) = SHELL.relock().as_ref() {
        events.send(
            "pages.broadcast",
            &json!({"channel": channel, "data": data}),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_broadcast_reaches_the_last_shell_that_started_and_nothing_after_it_ended() {
        let _held = crate::ipc::TEST_LOCK.blocking_lock();
        *SHELL.relock() = None;
        broadcast("vms:changed", json!({"lost": true}));

        let (first, _keep_first, mut first_frames) = Events::capture();
        attach(first);
        let (second, keep_second, mut second_frames) = Events::capture();
        attach(second);
        broadcast("vms:changed", json!({"recipes": []}));
        assert!(first_frames.try_recv().is_err());
        let frame = second_frames.try_recv().unwrap();
        let line: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(
            line,
            json!({"event": "pages.broadcast", "data": {"channel": "vms:changed", "data": {"recipes": []}}})
        );

        drop(keep_second);
        broadcast("vms:changed", json!({}));
        assert!(second_frames.try_recv().is_err());
        *SHELL.relock() = None;
    }
}
