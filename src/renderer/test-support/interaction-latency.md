# Interaction latency checks

Run the optional timing checks on an idle machine. The ordinary tests assert ordering, row counts and state identity without clock thresholds. To see every timing sample group in Vitest output, use the following commands from the repository root.

```sh
for fixture in $(git grep -l MOMO_INTERACTION_PERF -- 'src/renderer/*.test.ts' 'src/renderer/*.test.tsx'); do
  MOMO_INTERACTION_PERF=1 bunx vitest run --project renderer --disableConsoleIntercept \
    "$fixture" -t 'times |measures cached' || exit 1
done
cd native/momo
cargo test -p momo-agent -p momo-agentctl -p momo-core --lib ipc_latency -- --ignored --nocapture
```

The tables show nearest-rank p95 / p99 in milliseconds. Each pair compares the same workload before and after the change on macOS arm64, starting at dev `dd46d698` (the live-row key comparison starts at `4abf003e`). Times can vary with host load. Repeat a group in isolation to investigate a miss. No samples are discarded after warmup.

## Renderer

These are local measurements with fixture data. Linkedom runs React and checks the DOM without layout or pixels. The first commit ends at the React Profiler callback. The longer interval includes the remaining effects flushed by React `act`. The picker and role fixtures hold the live IPC reply until close. Each opens a cached catalog of 1,000 models, with 12 configured rows in each role view. The Run and Settings cases measure their orchestration sections. Each uses 5 warmups and 100 measurements in Vitest 5.1.2 with Node 24.13.0. The final run measures each file in a separate Vitest invocation. The initial optimization column precedes reuse of the provider lists and the extra sidebar changes.

| Path | Before | Initial optimization | Final Vitest |
| --- | ---: | ---: | ---: |
| Model picker, first commit | 159.674 / 196.556 | 10.295 / 14.288 | 7.352 / 10.107 |
| Model picker, including effects | 246.146 / 269.194 | 15.913 / 25.917 | 10.827 / 15.477 |
| Run roles, first commit | 11.621 / 12.832 | 10.120 / 12.553 | 4.721 / 7.177 |
| Run roles, including effects | 19.429 / 23.165 | 10.841 / 15.742 | 6.467 / 9.359 |
| Settings roles, first commit | 13.119 / 14.821 | 6.864 / 11.754 | 3.190 / 7.141 |
| Settings roles, including effects | 15.176 / 32.349 | 10.545 / 18.192 | 7.426 / 13.598 |

Session workloads use 2,500 sessions, 100 open tabs and 20 bots for the bot case. The paired runs below used Bun 1.4.4 with 5 warmups and 100 measurements. The first row includes React commit in linkedom, alternating filters with 1,250 matches. The other rows time list computations. The first two columns of numbers are the paired Bun results. The final column uses the checked-in Vitest cases under Node, after caching folder facts per listing, reusing creation times and skipping absent opener links.

| Path | Before | Initial optimization | Final Vitest |
| --- | ---: | ---: | ---: |
| Session picker input to DOM | 194.35 / 211.79 | 18.68 / 22.09 | 8.554 / 9.764 |
| Sidebar families and open tabs | 50.32 / 54.22 | 2.62 / 4.60 | 1.936 / 2.175 |
| Filter the sidebar | 26.94 / 30.69 | 0.88 / 1.21 | 0.129 / 0.352 |
| Recent search and open tabs | 50.71 / 63.12 | 0.76 / 1.09 | 1.127 / 1.595 |
| Alphabetical sort | 20.95 / 22.21 | 1.68 / 2.54 | 1.765 / 2.538 |
| Bot trees on expansion | 24.70 / 28.50 | 3.90 / 4.71 | 3.709 / 4.292 |

Vitest state checks measure through publication to subscribers. The streaming row check times construction of the row and key arrays from an already indexed history. The running tab's page is held until selection changes, exercising the previous 100 ms timeout. Enter uses a mounted composer with 2,000 earlier messages. The separate transcript check renders an echo after one exchange. These intervals come from separate fixtures and should not be added together.

| Path | Samples | Before | Initial optimization | Final Vitest |
| --- | ---: | ---: | ---: | ---: |
| Select a running tab | 100 | 103.339 / 105.673 | 0.136 / 0.169 | 0.057 / 0.083 |
| Update status among 2,000 tabs | 200 | 3.578 / 4.847 | 0.141 / 0.260 | 0.118 / 0.195 |
| Seed 100 tabs from one 1,000-model snapshot | 100 | 24.999 / 32.015 | 0.793 / 0.964 | 0.309 / 0.635 |
| Reconcile 20,000 retained messages | 200 | 4.734 / 6.607 | 0.402 / 0.455 | 0.155 / 0.234 |
| Append one streaming row to 20,000 history rows and keys | 100 | 2.880 / 4.203 | 0.414 / 0.558 | 0.094 / 0.205 |
| Unchanged 5,000-task list | 200 | 1.759 / 2.410 | 0.410 / 0.748 | 0.308 / 0.406 |
| One task changed | 200 | 2.717 / 3.733 | 0.519 / 1.182 | 0.435 / 0.552 |
| Enter to optimistic store update | 100 | 0.143 / 0.322 | 0.180 / 0.246 | 0.120 / 0.143 |
| Optimistic echo to transcript DOM | 100 | 3.620 / 6.253 | 4.225 / 5.568 | 2.817 / 3.011 |

The composer already publishes before the RPC. Both send measurements stayed within budget. The small p95 increases in the first comparison did not repeat in the final run. Physical screen presentation, cold launch, real device links and provider responses require separate measurements.

### Timing variability

Intermediate repeat runs missed the 16 ms first-commit target. Settings reached 20.191 ms at p99 with the suites together, and the picker reached 45.638 ms and 50.084 ms alone before the final catalog cache. Sidebar grouping reached 17.899 ms in isolation before the last changes to folder and opener lookups. These runs stayed within 100 ms. All 14 timing cases passed with the original thresholds on dev `362cdaf8`, both per file as tabulated above and together (picker first commit p99 15.601 ms, sidebar grouping p99 2.064 ms). A per-file repeat on `59bd34ec`, after the prompt and sidebar changes landed, passed all 14 cases again. The picker, Run and Settings first commit p99 values were 10.163, 7.126 and 4.725 ms. Enter to publication took 0.124 ms at p99 and the echo took 3.649 ms. A 16 ms wall-clock limit can still be missed when the host is busy.

## Rust

Each debug-profile test measures 100 requests, including JSON encoding of each response. The tab tests also include the round trip through the pool. They seed 1,000 local tabs and verify that no external lookup is requested. The bot feed uses 16 bots, each with 64 sessions, 256 recorded workers and 16 open items. Every delta is against the original version and returns one changed item. The account test reads a managed Codex fallback catalog with 100 models and 8 KiB of instructions per model. It keeps the profile alive for all requests and includes the first load. These tests enforce 50 ms at p95 and 100 ms at p99. They exclude transport to another machine and the UI.

| Path | Before | After |
| --- | ---: | ---: |
| Bot board seed, `bots:itemsV2` | 81.671 / 119.249 | 4.952 / 5.092 |
| One changed item, `bots:itemsV2` | 0.068 / 0.076 | 0.030 / 0.035 |
| Window tabs, `tab:get-all` | 8.666 / 12.267 | 3.382 / 4.247 |
| Sidebar summaries, `summaryFactsAll` | 23.329 / 37.601 | 4.322 / 4.411 |
| Account models, `accounts:list` | 24.273 / 37.238 | 0.514 / 0.561 |

The tab and summary paths now index requested entries once and use the pool's local folders directly. The bot seed serializes the visible worker tail and keeps private fields out of the projection. The account read parses a bounded byte slice and releases the registry lock during warm Codex catalog reads. The renderer shares concurrent model revalidations for the same host. Forced reads after a mutation still issue their own request.
