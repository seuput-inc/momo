//! The momo-core processes main asks for, owned by the shell and independent of Node (H final,
//! docs/rust-node-removal.md §3): the `owner.rs` link (`crates/core/src/owner.rs`, the same file `momo-core --own`
//! runs), the one owner that spawns the cores and holds their stdio, and the end of every core. A core's `core.*` events
//! are logged, its end reaches `core_ipc`, and its page pushes go into the windows' outboxes (`core_pages`). Whoever
//! asks for the cores (today main over `node_host::core_owner`) hears their events through `forward_events`; the rest of
//! the shell only ends them (`end_all`). Deleting `node_host` leaves this module whole.

use crate::{core_ipc, core_pages, log};
use serde_json::Value;
use std::sync::{Arc, LazyLock, OnceLock};

// The owner of the momo-core processes (the same file `momo-core --own` runs; its stdio server is that binary's only).
#[allow(dead_code)]
#[path = "../../core/src/owner.rs"]
pub(crate) mod owner;

/// Where the cores' `core.ended` (and other non-start) events go after the shell has seen them: the asker's
/// connection. Set once, before the first core can start.
static FORWARD: OnceLock<fn(&str, Value)> = OnceLock::new();

/// Sends the cores' events, after the shell's own handling, to `forward` (the asker of the cores). The first call wins.
pub(crate) fn forward_events(forward: fn(&str, Value)) {
    let _ = FORWARD.set(forward);
}

/// Spawns the cores asked for, holds their stdio and reports their end (`core.*` events). Each core's page pushes go
/// into the windows' outboxes (`core_pages`), in its stdout's order.
pub(crate) fn owner() -> &'static Arc<owner::Owner> {
    static OWNER: LazyLock<Arc<owner::Owner>> = LazyLock::new(|| {
        owner::Owner::with_pages(
            Arc::new(|event: &str, data: Value| {
                if matches!(event, "core.started" | "core.startFailed" | "core.ended") {
                    log::log(event, data.clone());
                }
                if matches!(event, "core.started" | "core.startFailed") {
                    return;
                }
                if event == "core.ended"
                    && let Some(generation) = data["generation"].as_u64()
                {
                    core_ipc::ended(generation);
                }
                if let Some(forward) = FORWARD.get() {
                    forward(event, data);
                }
            }),
            Some(Arc::new(|page: owner::PageEvent| match page {
                owner::PageEvent::Push(push) => {
                    core_pages::push(push.generation, push.win, &push.ch, push.pushed, &push.data)
                }
                owner::PageEvent::Ended { generation } => {
                    core_ipc::ended(generation);
                    core_pages::ended(generation);
                }
            })),
        )
    });
    &OWNER
}

/// Ends every core and waits until they and what they run are gone (the quit's last step, or a forced end).
pub(crate) fn end_all() {
    owner().end_all();
}
