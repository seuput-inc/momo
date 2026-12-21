# Why bots cannot answer Momo confirmation cards

In v0.18.30 the application catalog classifies `cards.answer` as `Never`. A person answers a
`[Momo]` confirmation. Even full control cannot answer a card that already exists.
[Bot runtime identity](bot-runtime-identity.md) identifies a caller. It grants no approval.

## Three different requests

- The [confirmation transport](../../native/momo/crates/agentctl/src/agentctl/service/host.rs)
  sends the caller tab, title and message. The [desktop callback](../../native/momo/crates/core/src/pool/desktop_control/callbacks.rs)
  refuses an outside caller. For a live session it checks the affirmative result of
  [the bridge confirmation](../../resources/gui-bridge/agent-control.ts). Dismissal grants nothing.
- The [worker question router](../../native/momo/crates/agentctl/src/agentctl/service/route.rs)
  can send an ordinary ask or form to the bot whose dispatch began the run. The bot names that
  open request to answer or escalate it to the owner. A late answer cannot apply to the next card.
  Sign-in prompts, approvals, Momo confirmations and A2UI interaction markers stay out of this route.
- The [session answer handler](../../native/momo/crates/agentctl/src/agentctl/service/messages.rs)
  filters Momo confirmations out entirely. For an eligible tool approval in another session,
  approving requires the effective approval permission. Denial is allowed without it.
  Provider safety approvals remain interactive.

The work-question journal records submissions on a best-effort basis. A missing entry cannot
establish whether anyone answered. An entry cannot prove delivery or authorization. See the
[routing tests](../../native/momo/crates/agentctl/src/agentctl/service/route_tests.rs).

## Which agent-control operations raise cards?

For the catalog, **A** asks even with Manage enabled and **M** asks when Manage is off.
Full control skips both catalog classes. **S** marks a service-specific check described below.
The assessment column preserves the November 2026 design review. A candidate has no delegated
authority.

| Operation | Gate | Effect and reversibility | Assessment |
|---|---|---|---|
| `sessions.delete` | A | Erases a saved session permanently | Person — data loss |
| `sessions.hand_off` | M | Moves a session to another device. It can be moved back. | Person — cannot recall disclosed data |
| `updates.check` | M | Checks a release server. It installs nothing. | Candidate — a read for one host |
| `updates.download` | M | Downloads a removable file. It installs nothing. | Candidate only for a pinned artifact and host |
| `updates.apply` | A | Installs code and restarts the app. Rollback is uncertain. | Person — affects other sessions |
| `app.quit` | A | Ends all running turns. Reopening may resume them. | Person — interrupts others |
| `accounts.github_sign_in` | A | Starts account linking. Disconnecting is separate. | Person — account access |
| `accounts.provider_sign_in` | A | Starts provider login. Disconnecting is separate. | Person — account access |
| `mobile_web.set_enabled` | A on, M off | Changes network access. The switch is reversible. | Person — access policy |
| `extensions.install_plugin` | A | Installs executable code. Removing it cannot undo execution. | Person — code installation |
| `extensions.install_mcp` | A | Adds executable code or a network endpoint | Person — removing configuration does not undo access |
| `extensions.mcp_install_preset` | A | Installs a catalog preset across projects | Person, since the preset can run code or contact a service |
| `extensions.mcp_manage` | A | Tests, enables, disables or removes an installed server | Person, since testing can start a program and changes affect other sessions |
| `extensions.mcp_use` | A | Enables another tool's server definition | Person — enables execution or network access |
| `extensions.mcp_sign_in` | A | Starts server login. Revocation is separate. | Person — account access |
| `memory.purge` | A | Erases all memory permanently | Person — data loss |
| `memory.delete_page` | A | Removes a page. Restore is available. | Person — deleting user data |
| `memory.sweep` | A | Evicts pages without a batch restore guarantee | Person — data loss |
| `remote.connect` | A | Connects a device. It can be blocked later. | Person — access policy |
| `remote.block` | M | Blocks a device. It can be unblocked. | Person — access policy |
| `remote.unblock` | A | Lets a blocked device reconnect | Person — access policy |
| `remote.set_allowed_users` | A | Changes allowed accounts. The previous list can be restored. | Person — access policy |
| `settings.proxy` | A | Redirects app traffic. Restoring the setting cannot undo disclosure. | Person — privacy |
| `settings.appAutoUpdate` | M | Changes automatic app installation through a reversible setting | Person — future code changes |
| `settings.toolsAutoUpdate` | M | Changes automatic tool installation through a reversible setting | Person — future code changes |
| `settings.rotation` | M | Changes which account runs a session | Person — account and billing attribution |
| `app.undo` | S | Restores the last eligible setting | Person — depends on the actual setting and restored value |
| Bot creation | S | Creates a persistent agent. Removing it does not undo its work. | Person — future activity |
| Session stop | S | Interrupts another session's work | Person — exact run may not resume |
| Session close | S | Closes another session's tab | Person — active work may be interrupted |
| Open-session deletion | S | Erases the session file permanently | Person — data loss |
| Stored-session deletion | S | Erases the session file permanently | Person — data loss |
| Worktree merge | S | Changes the parent checkout. A later commit can revert it. | Person — current card does not pin both commits |
| Schedule creation | S | Creates future runs. Cancellation cannot undo prior runs. | Person — effects not yet known |
| Schedule creation with a precheck | S | Schedules a command | Person — cancellation cannot undo command effects |
| Schedule update with a new precheck | S | Replaces an executable command | Person — cannot undo prior execution |

## Where the checks apply

The [catalog](../../native/momo/crates/agentctl/src/agentctl/app/catalog.rs),
[MCP actions](../../native/momo/crates/agentctl/src/agentctl/app/catalog/mcp.rs) and
[settings](../../native/momo/crates/agentctl/src/agentctl/app/settings.rs) declare the gates.
[App control](../../native/momo/crates/agentctl/src/agentctl/app/control.rs) evaluates the current
tier when undoing a change. `agent_power.set` requires full control and offers no card to elevate it.

- [Session stop](../../native/momo/crates/agentctl/src/agentctl/service/sessions/stop.rs) checks
  ownership and whether a person is using the session. Closing a resting tab can proceed without
  a card. Deleting another session the caller did not open requires a card unless full control is on.
- [Merge](../../native/momo/crates/agentctl/src/agentctl/service/work.rs) and
  [bot creation](../../native/momo/crates/agentctl/src/agentctl/service/work/bots.rs)
  request confirmation when effective management permission is off.
- [Schedule creation](../../native/momo/crates/agentctl/src/agentctl/service/work/schedule.rs)
  also checks management permission. Supplying a nonempty local precheck on creation or update
  separately requires confirmation. A remote device's precheck cannot be set through this route.

## November 2026 design review

The review considered what would be necessary to delegate a specific decision. A protected
designation would have to be revocable even for open cards. The host would have to bind a one-use
request to an immutable operation and target, reject replacements and retries, and distinguish a
person's decision from a bot's in the audit. For a release, the target would include the repository,
ref and commit. The current boolean confirmation contract does not implement such delegation.
The [same-user threat model](../../.momo/rules/multi-viewer-web.md#threat-model) also leaves local
processes under the same OS user outside the isolation guarantee.
