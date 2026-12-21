# Multi-session performance after the Orca comparison

**Reviewed at v0.18.30.** The [original performance plan and fixture results](https://github.com/seuput-inc/momo/blob/v0.18.30/docs/perf/orca-parity-optimization.md)
describe the earlier `orca/perf-orca-parity-p1` branch. That report combined projections, synthetic payloads
and configured thresholds. Its percentages are not measurements of installed v0.18.30 applications.
The six investigation IDs below follow the same parts of the system through the native migration.

## B1–B3. Background sessions and process accounting

[The desktop memory watch](../../native/momo/crates/core/src/pool/desktop_watch.rs) samples once per desktop
with a normal five-second interval. [Pool memory facts](../../native/momo/crates/core/src/pool/api.rs)
collect local tabs and request their facts in one batch. Each tab's quiet decision uses that shared result.
Hosted views and tabs on another device are excluded from the local list.

[The hibernation engine](../../native/momo/crates/agent/src/memory/hibernate.rs) evaluates memory pressure,
the idle window and tab state. The default proactive quiet window is **30 minutes**. Selecting Never disables
the proactive window. Memory pressure can still nominate an eligible session. Visible, busy or unready tabs,
pending work or questions, and blocking children protect a session. A completed worker can release memory
under pressure if the remaining checks pass. The desktop watch rechecks the saved session and exact process
before asking the pool to sleep a tab.

[Process accounting](../../native/momo/crates/agent/src/procs/accounting.rs) groups process trees by
`MOMO_SESSION_TAG`, aggregates memory and CPU, distinguishes child processes, console hosts and shared workers,
and reports orphan groups. [Resource IPC](../../native/momo/crates/core/src/ipc/resources.rs) coalesces
concurrent local workspace reads. See [storage and resource management](../design/orca-storage-resource-port-plan.md)
for manual actions and host dependencies.

## B4–B5. Streaming and desktop delivery

| Stage | Retention and recovery |
| --- | --- |
| Turn completion | [RunMessageBuffer](../../native/momo/crates/agentctl/src/sidecar/messages.rs) keeps a suffix of message-end payloads for reconstructing a compacted or deferred final frame. It retains up to 256 entries and 8 MiB of counted payload. An oversized entry is skipped. |
| Waiting for a final event | [Held frames](../../native/momo/crates/agentctl/src/sidecar/lane.rs) shed low-priority progress when the queue reaches 2,048 frames or a new payload would cross 16 MiB. These thresholds do not discard terminal events. |
| Shell to WebView | [Page pushes](../../native/momo/crates/tauri-shell/src/page_push.rs) use a per-document FIFO before and after readiness. [The batcher](../../native/momo/crates/tauri-shell/src/page_push_coalesce.rs) resets on overflow at 4,096 pending pushes. A batch targets at most 64 pushes and 512 KiB of script. The first item can exceed the byte target. |

These figures bound specific buffers or guide batching. Total process memory also includes decoded data,
renderer state and OS allocations. In particular, a batch size alone does not predict a speedup.

## B6. Hidden transcript state

[The renderer](../../src/renderer/lib/tab-dehydration.ts) can release heavy transcript, tool and subagent data
for eligible hidden tabs while retaining drafts, prompts and the subagent roster. Its default idle window is
two minutes. This is separate from putting a session process to sleep. When focus returns, the renderer seeds
available [transcript snapshots](../../src/renderer/lib/transcript-snapshot.ts) and requests fresh content.

[Background event handling](../../src/renderer/lib/background-event-throttle.ts) skips high-frequency deltas
and marks affected tabs for rehydration. [Subagent transcript caching](../../src/renderer/stores/subagent-transcripts.ts)
evicts least recently used entries and can resume reads by byte offset.

## Checking a regression

- For a session that stays resident, compare the quiet and pressure decisions with the tests in the hibernation
  module. For unexpected children, start with the process accounting tests and the session tag.
- For a stalled page, check the shell's overflow and receipt tests, then verify continuity across a reset.
- For blank content after switching tabs, use the [renderer retention tests](../../src/renderer/lib/tab-dehydration.test.ts),
  [RPC event tests](../../src/renderer/hooks/use-rpc-events.test.tsx) and
  [viewport scenarios](../../e2e/transcript-viewport.e2e.ts).
- For startup size, [the bundle checker](../../scripts/check-main-bundle.ts) measures the built first-screen
  graph against the current budget. For GPU data, see the [terminal measurements](terminal-gpu-renderer.md).
