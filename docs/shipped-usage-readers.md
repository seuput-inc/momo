# What the account usage panel can show

**v0.18.30, tested with [omp 19.6.0](../src/shared/omp-tested.json).** The [usage book](../native/momo/crates/agent/src/usage/mod.rs) combines readings for registered accounts. The desktop status-bar popover and the phone or tablet sidebar share [UsagePanel](../src/renderer/components/usage/UsagePanel.tsx). [Insights](../src/renderer/components/usage/UsageDetails.tsx) reads the same [overview](../src/renderer/stores/usage-overview.ts) and can request history.

## Sources

| Account | Where readings come from |
| --- | --- |
| [OMP](../native/momo/crates/agent/src/usage/active/omp.rs) | The registered profile's stock usage reports or live tab bridge. The active reader also handles legacy Gemini CLI quotas. Google AI Ultra uses account-wide quota reads with omp 19.6.0, and per-model windows retain their model identity. |
| [Claude Code](../native/momo/crates/agent/src/usage/active/claude.rs) | Active usage reads with the account's own sign-in and rate-limit events during turns. |
| [Codex](../native/momo/crates/agent/src/usage/active/codex.rs) | Active usage reads and app-server rate-limit snapshots. A monthly spend-only limit can supply the sole window. An API-key sign-in has no plan windows on this route. |
| [Antigravity](../native/momo/crates/agent/src/usage/active/antigravity.rs) | The registered account's CLI usage report, including model pools. |

[Active refresh](../native/momo/crates/agent/src/usage/active/mod.rs) can run without an open chat. [Usage IPC](../native/momo/crates/agent/src/usage/ipc.rs) exposes the overview, history and refresh. A provider may have more than one account or multiple sign-ins. The selected sign-in and source of each reading matter when comparing figures.

## Windows and credits

A window describes a quota over a period or for a model. For stock limits the [normalizer](../native/momo/crates/agent/src/usage/normalize.rs) looks for a used fraction, used amount divided by a positive limit, a percentage, then the inverse of a remaining fraction. A warning or exhausted status can survive without a measured fraction. The panel draws bars only for measured windows.

A credit figure is the amount the account can still spend. A quota denominated in dollars or credits does not by itself establish a balance. [Bridge settings](../resources/gui-bridge/settings.ts) use the [credit reader](../resources/gui-bridge/account-credits.ts) to recognize the following cases when stock supplies the relevant fields.

| Stock report | Separate figure |
| --- | --- |
| Anthropic | Positive remainder under a positive monthly extra-usage cap |
| Factory Droid | Extra balance in USD |
| Cursor | Prepaid individual API usage, distinguished from the included allowance |
| Charm Hyper and CommandCode | Remaining credit balance |
| Devin | Positive overage balance from subscription metadata |
| OpenAI Codex | Explicit unlimited credits or a positive balance when the fetched response confirms credits. [Per-account report state](../resources/gui-bridge/last-reports.ts) remembers the result when stock's cached report omits the raw response. |

A zero or missing balance produces no badge. The usage book keeps a reading with credits even when it has no measured window. The normalizer excludes the matching credit limit from the window list to avoid counting the same figure twice. [CreditsFigure](../src/renderer/components/settings/providers/AccountQuota.tsx) provides the compact value and accessible explanation.

## Coverage and historical evidence

[Native usage tests](../native/momo/crates/agent/src/usage/tests.rs) cover account attribution and quota normalization. [Panel tests](../src/renderer/components/usage/UsagePanel.test.tsx) include credits on distinct sign-ins. The [historical #50 capture](../e2e/shipped-credits.e2e.ts) uses two synthetic accounts and checks geometry and attribution on both surfaces. It makes no provider requests.

The [earlier 23-reader survey](https://github.com/seuput-inc/momo/blob/2ffb51e6ec7b31df35d653e7cdfdc0a02c60d515/docs/shipped-usage-readers.md) was specific to stock 19.2.0 and the [historical comparison](shipped-captures.md). Reader registration changes independently of the panel. The [bridge registry](../resources/gui-bridge/omp/pi-ai/usage/registry.ts) delegates to the installed stock package. The table above describes Momo's current credit mappings and makes no claim that every subscription returns a report.
