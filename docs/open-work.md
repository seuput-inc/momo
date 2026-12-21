# Finding current work

**Archived triage list, 20 November 2026.** The
[original defect log](https://github.com/seuput-inc/momo/blob/v0.18.30/docs/open-work.md)
records the earlier 0.134–0.135 candidate cycle. Its issue IDs, branch names, CI receipts and status labels
belong to that cycle. A green candidate check there cannot establish the status of a current issue.

**At v0.18.30**, check the owning bot's items for assignments and decisions. Use the
[work board](work-board-design.md) for live activity and the [changelog](../CHANGELOG.md) for shipped changes.
[Item state](../native/momo/crates/agentctl/src/agentctl/journal/items.rs) tracks work separately from a tab's
lifetime. A closed tab alone does not settle an item.

## Following up an old report

| Archived group | Where to check the current behavior |
| --- | --- |
| T and A — to-dos and queued messages | [To-do dock](../src/renderer/components/chat/dock/TodoDockCard.tsx), [queue](../src/renderer/components/layout/composer/ComposerQueue.tsx) and [composer rules](../.momo/rules/composer.md) |
| B and C — relaunch, sessions and tabs | [Desktop resume](../native/momo/crates/core/src/pool/desktop_resume.rs), [resume state machine](../native/momo/crates/agent/src/resume/machine.rs) and [remote devices](remote-devices.md) |
| D and E — updates and unavailable capabilities | [Desktop update flow](../native/momo/crates/core/src/app_update/desktop.rs), [bridge health](../native/momo/crates/core/src/hub/bridge_health.rs) and [update guide](updates.md) |
| F — memory and unexpected exits | [Session resource management](perf/orca-parity-optimization.md) and [troubleshooting](troubleshooting.md) |
| G and R — tests and candidate failures | [CI](../.github/workflows/ci.yml), [release gate](../.github/workflows/release.yml) and [Windows development](windows-dev.md) |
| H and I — earlier requests and access boundaries | [Check control](design/check-control.md), [agent runtime](architecture/multi-agent-runtime.md) and [control rules](../.momo/rules/control-tools.md) |
