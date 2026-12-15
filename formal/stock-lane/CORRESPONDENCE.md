# Correspondence: StockLane.tla ↔ code

All code is `native/momo/crates/services/src/stock/mod.rs`. A lane is one task (`Lane::start`) that takes one message at a time from its inbox, so each lane action is atomic: nothing of the lane's state is shared with another task.

| Model | Code | Atomic because |
|---|---|---|
| `Request(r, probe)` | In `Lane::start`, `Input::prepare` applies the viewer's lease decision and schedules a named shell lookup if needed. A named create has no line until `ShellReady`. `Lane::request` appends the ID, inserts `Pending`, checks for retirement, and either flushes or asks for a start. | The result of the lookup can already be in the inbox, but the lane cannot handle another message before `request` returns. `ViewerSeen` updates presence without writing a frame. |
| `ShellReady(r, ok)` | `Msg::ShellReady` from that create's task sets its line or fails and removes it. A missing ID receives neither a line nor a reply. The lane calls `flush`. | One message. An outstanding result stays in `probes` until handled, even after a timeout, exit, failed start, or stop. |
| `Flush(g, q, outstanding)` | `Lane::flush` writes the ready prefix to the running worker's stdin in FIFO order. It skips IDs absent from `pending` and stops at the first live entry without a line. | Synchronous inside request, start, shell-result, or withdrawal handling. `writes` records each terminal frame in send order, including order within the batch. |
| `Outlived` | `Lane::outlived_its_omp`: not the terminals worker, nothing unanswered, no other request pending, omp's `package.json` present and the install's stamp (each tracked path's time and size, or absent) differs from the one read just before the worker started | read inside `request`; the stamp is one `metadata` call per file, read in the lane's own step |
| `Ask` | `Lane::request` takes an ID from the process-wide `NEXT_ID`, then calls `start_desktop` or sends `stock.launch`. | inside `request` |
| `Launched(l, ok)` | `Lane::launched` rejects an obsolete start. A matching start must pass admission and spawn before the lane flushes ready frames. A final failure clears the queue and fails pending calls. | One final `Msg::Launched`. A retry on `omp_unavailable` reuses the ID without changing lane state. A matching start may still spawn after every caller timed out. |
| `TimerFires(r)` | The `stock.request` handler's `wait` returns a timeout or cancellation and sends `Msg::GaveUp`. `place` has already submitted the request in frame order. | The handler decides once. Its biased `select!` takes an answer that is already available. |
| `GaveUp(r)` | `Lane::gave_up` removes the pending ID. If it was unsent, a running lane flushes past it. Otherwise the worker gets `{cancel}`, and only a stock worker gets a grace. | One message. `TimerFires` alone does not remove an entry. A concurrent shell result can still send the frame until the lane handles `GaveUp`. |
| `WorkerAnswers(g, r)` | the worker writes `{id, result}` / `{id, error}` (also `withdrawn`) | environment |
| `ReadLine(g, r)` | `read_lines` → `Msg::Line` → `Lane::line`: a line of a worker that is not the lane's is dropped (`Lane::current`) | one message |
| `Grace(g, r)` | the sleeping task of `gave_up` → `Msg::Overdue` → `Lane::overdue` | one message |
| `Idle(g)` | the sleeping task of `arm_idle_exit` → `Msg::Idle` → `Lane::idle` | one message |
| `WorkerExits(g)` / `ReadExit(g)` | the worker's waiter task → `Msg::Exited` → `Lane::exited` | one message |
| `LetGo(why)` | `Lane::let_go` (the worker's stdin sender is dropped, which closes the pipe once its writer wrote what was queued); `overdue` also asks the waiter task to kill | inside the message |
| `Fail` | `Lane::fail_pending` | inside the message |
| `Stop` | `stock.stop` / `close_all` → `end_lanes` → `Msg::Stop` → `Lane::stop`; the lane's task ends and its table entry is removed under the table's lock, so a later request makes a fresh lane | one message; the model keeps one lane and empties it, which is the fresh lane's state |
| `OmpChanges` | another process changes the omp install: omp's package, a dependency in its scope, the install's manifest or lockfile. The core collects the paths before notifying the lane of the launch and reads the stamp before spawn. An install still being written when the worker starts sets `changed` once it writes another tracked file | environment |

## Abstractions that could hide a bug

- **Terminal IDs name arrival ranks.** The first terminal request is 1 and the second is 2, regardless of their real `NEXT_ID` values. This renames IDs in lane receive order, not allocation order. Each arrival can be a create with its own probe or a ready frame such as a dispose. Two creates can finish in either order. Stock and extensions keep their original request choices. Test-only lane reassignment and idle overrides in `Tuning` are not modeled.
- **The queue contains live entries only.** `waiting` is the Rust deque with IDs absent from `pending` filtered out. Removing an ID early in this projection cannot unblock a real write sooner: a running lane flushes in the same handler, and a lane without a worker cannot write. One-shot IDs cannot become live again.
- **Probe state is independent of the worker.** For an unsent live entry, membership in `probes` means `Pending.line` is absent. A probe can still return after its entry was removed. The model omits the shell path, payload bytes, and task scheduling. A delayed, failed, or missing result is allowed.
- **The fresh lane after a stop is the same lane, emptied.** The code makes a new task with a new inbox; timers and reader tasks of the old one send into a closed inbox. The model lets those late messages reach the emptied lane, which is more than the code allows.
- **Launch numbers never repeat.** They come from one process-wide counter. A per-lane counter would restart after a stop and the model's `launching # l` check would not describe the code.
- **The idle timer's epoch is not modelled.** `idle_epoch` makes an idle timer armed before a newer request or answer do nothing, so a worker stays its whole idle time after its last answer. Without it a worker could be let go early but still only with nothing unanswered; that is a timing property, outside an untimed model. The model lets every idle timer ever armed fire.
- **Time.** Timers fire at any moment after they were armed. That a grace is 30 s or an idle exit 60 s is not checked.
- **`unanswered` belongs to the worker.** In the code it is a field of `Running`, so it empties when the worker goes; the model empties it in `LetGo` and `ReadExit`.
- **The worker's queue is not modelled.** That a withdrawn request never runs is the worker's own rule (`resources/gui-bridge/stock-helper/dispatch.ts`, pinned by `stock-helper.test.ts` "createDispatcher"); here a worker answers any request it was sent, in any order, or never.
- **A worker's last lines and its exit are two messages.** A line read after the exit was handled is dropped, in the model and in the code; the request then failed with the exit, as it did in the TypeScript (`exit` before the last `data`).
- **Writes to a worker never block the lane.** They go through an unbounded channel to the worker's writer task; a worker that stopped reading its stdin cannot stop the lane from handling timeouts.

## The worker's FIFO turn is not `ReadLine`

`sent[r]` means `Lane::flush` handed the frame to the worker's stdin writer. A timeout after that handoff arms the stock grace even when the running predecessor has not timed out. `dispatch.ts` acknowledges a queued withdrawal in its original turn. While the worker stays current, reading the predecessor's reply does not clear the grace for the withdrawn ID. A request that times out before launch has no such grace.

`dispatch.ts` can finish `sessions.list` and start the next `sessions.delete` before the lane reads the list reply. Stock can remove the journal and its artifacts in that interval (`stock-helper/sessions.ts`). If `Lane::stop` wins the race with `ReadLine`, both callers fail. `src/main/session-mutations.ts` records no tombstone for a failed delete. If the list is still running when `host.ts` receives EOF, the worker exits without starting the queued delete. Waiting for `ReadLine` to admit the delete loses the first outcome. Running it unconditionally on stop loses the second.

`src/main/stock-helper.test.ts` pins the queued request as the only reason for a recycle. Its stop case holds reply delivery and checks the file effects before and after a blocked handler. These worker turns are outside the model.
