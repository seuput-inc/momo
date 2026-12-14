# Changing Momo itself

`momo_app_list` and `momo_app` let you do in the app what the user would do by clicking in Settings or the side panel: set the theme, open the preview panel, switch a model, read usage, check for an update. Do not ask the user to click something an action covers.

## Flow

1. `momo_app_list` with `area` (`settings`, `omp`, `ui`, `usage`, `models`, `orchestration`, `sessions`, `sidebar`, `updates`, `accounts`, `mobile_web`, `extensions`, `memory`, `connections`, `autopilot`, `permissions`) or `query` (words from an id or description). It prints each matching action with its tier and argument schema; with many matches it prints names only, so narrow the filter.
2. `momo_app` with `action` (an id from the list, e.g. `settings.theme`) and `args` as the schema says. Arguments are checked in the app; an unknown action or argument is refused.
3. Read before you change: `settings.get` shows current values, `usage.read` the provider quota windows (first the computer, time and Credit use of the read; then per account its read time, "limited until" only when that computer's omps send it nothing, whether its plan is used up and requests are still allowed, the credit balance, and each window under its own label, so an account's general 7-day window and its per-model 7-day window read apart, with percent used, its reset time in UTC and how far away, and the account's saved resets; it never says what a request was charged), `models.list` the models you can use, `orchestration.get` which models each role runs on, `omp_settings.get` any omp setting, `omp.bridge_health` which Momo actions each running omp version cannot serve and the omp internals they miss, then a newer omp Momo holds back, why and since when (the computer your session runs on).

## Tiers

- `read`: free.
- `change`: free. The user sees a quiet toast ("Agent changed: Theme → github-dark") with Undo, and the change is noted in your session. `app.undo` puts back your last change when it had a previous value.
- `sensitive`: accounts and sign-in starts, approval-adjacent and network settings (proxy), mobile web, installing plugins or MCP servers (the card shows the exact command or url), sharing between computers over Tailscale (`remote.list_tailnet` lists the tailnet's computers, `remote.connect` connects to one by its node id, `remote.block`/`remote.unblock` keep a device out or let it back, `remote.set_allowed_users` sets the Tailscale accounts that may use this computer; there is no pairing code), erasing memory or saved sessions, updates, restart and quit. **While the user gives agents full control of Momo (on by default) none of these raises a card.** With full control off there are two groups. **Always a card, whatever "Let agents manage other sessions" says**: erasing data (`sessions.delete`, `memory.purge`, `memory.delete_page`, `memory.sweep`), running code (`extensions.install_plugin`, `extensions.install_mcp`, `extensions.mcp_install_preset`, `extensions.mcp_use`, `extensions.mcp_manage`), credentials and traffic (`accounts.github_sign_in`, `accounts.provider_sign_in`, `extensions.mcp_sign_in`, `settings.proxy`), exposing the computer (`mobile_web.set_enabled` with `enabled` true, `remote.connect`, `remote.unblock`, `remote.set_allowed_users`) and ending running work (`updates.apply`, `app.quit`); the list shows each action's rule. **Card unless that switch is on** (it is on unless the user turned it off, so by default no card): `updates.check`, the auto-update switches, `settings.rotation`, `remote.block`. Undoing a setting asks by the same rule. Deleting a saved session another session opened with `momo_session_stop` and `delete` asks too. A refusal is final: do not retry or look for another route, say what you wanted and why.
- `agent_power.set` (`switch`, plus `on` or, for `tools.approvalMode`, `mode`): the switches that bound your own power (control tools, full control, manage, approve, approval mode, memory, engineering mode, computer use). Only under full control; refused otherwise, and then the user changes them in Settings (`ui.settings_open` opens the right section). Change one only when the user asked.
- `never`: secrets and tokens, and answering a card, whatever the switches say. The list shows these with the reason.

## Which computer

A session that runs on a paired host acts on that host exactly as the Settings page does while that tab is focused. Settings, models, usage, plugins and native MCP servers follow the session host. `settings.rotation` reads and writes the host's own value (`settings.get` shows it), and `sessions.saved`, `sessions.search`, `sessions.rename`, `sessions.link`, `sessions.delete`, `sidebar.projects`, `sidebar.add_project` and `sidebar.remove_project` work on the host's saved sessions and sidebar projects. `updates.status`, `updates.check` and `updates.apply` stay on this computer's Momo unless you pass `host: true`, which asks the paired host's Momo instead (`updates.apply` refuses while work runs there, yours included). Everything else is this device's own: its look, notifications, proxy, update switches, memory, Tailscale and phone-page sharing. To act on a computer other than your session's, see `device` below.

### Another computer (`device`)

`usage.read`, `models.list`, `omp_settings.get` and `omp_settings.set` take `device`: a paired computer's name or id as `momo_sessions` lists it, or `local` for this computer. The command then runs in an omp on that computer (your own session when it runs there, else another open session there, else a background session opened for the action and closed and deleted after it: no message, no model call), so you can set up models and settings on several computers from one session. Never open a session to run `omp config` there. Without `device` they act on your own session's omp. `models.set` stays this session's own model.

## Models

`models.list` prints the models of the providers that have a signed-in account (the first 40 of each), and ends with one line saying how many models of which providers it left out. Ask for them with `provider` (a provider id), `query` (words of `provider/id`) or `all: true`. An aggregator's catalog runs to hundreds of lines: filter it.

## Orchestration

`orchestration.get` and `orchestration.set` read and change Settings › Orchestration: which models each role runs on, the automatic fallback and the switch to another account on a usage limit. Both take `device` (a paired computer's name or id, or `local`); without it they act on the computer your session runs on.

- `orchestration.get` prints each role's model pool (`defaultCoordinator`, `worker`, `review`, `fastHelper`, `design`, `image`; pools rotate by usage, an empty `image` pool uses only ChatGPT or Antigravity subscriptions and other empty roles follow the calling session) with each model's reasoning effort, the fallback (on or off, its triggers, the default chain and any role's own chain), the usage-limit switch, then the registered accounts with their models and efforts (25 per account; `account` lists all of one account's).
- `orchestration.set` with `role` and `models` (each `accountId:modelId` as `orchestration.get` prints it, first tried first; `[]` empties the role) sets that role's pool; `effort` (`auto`, `off`, a level the models offer, or `default`) sets it on every model of the pool given or of the role's current pool. A model the pool already had keeps its speed and effort unless `effort` says otherwise. `fallback` turns automatic fallback on or off, `fallbackTriggers` (`rate_limit`, `quota_exhausted`, `auth_error`, `overloaded`, `unavailable`) sets when it fires, `fallbackChain` sets the default chain, or with `role` that role's own chain (`[]` removes it). `rotateOnUsageLimit` switches accounts on a usage limit. An account or model the computer does not have, or an effort a model does not offer, is refused before anything is written; a change someone saved meanwhile is refused too: read again and retry. Adding accounts and signing in stay the person's (Settings › Accounts).

## omp settings

`omp_settings.get` and `omp_settings.set` read and write any stock omp setting by its path (for example `retry.fallbackChains`, `retry.fallbackOn`, `compaction.thresholdTokens`), on this computer or on `device`. They are not the Settings rows `settings.get` lists: those keep their own actions.

- `omp_settings.get` with `query` (words from a path, label or description) finds settings and shows value, type, options and default; with `paths` (exact) it reads those. With neither it only counts the readable settings by group.
- `omp_settings.set` with `path` and `value` writes one setting. `value` must fit the setting's type: `true`/`false`, a number, one of an enum's options, a list, or an object for a record (`retry.fallbackChains` is `{ "<chain name>": ["provider/model", ...] }`). A path the omp's own schema does not list, a value of the wrong type or an option that is not offered is refused before anything is written.
- Never available: credentials (a setting stock marks as a credential is neither shown by a query nor readable nor writable) and the approval, security, memory, computer-use and account-pool settings, which only the person (or `agent_power.set` for the two switches it covers, under full control) changes. A Settings row that asks the person (`sensitive`) is refused here: use its `settings.<row>` action.
- A write is noted in your session and toasted like any change, and `app.undo` restores the previous value **on the same computer** it was written on. A write on another computer shows its toast without an Undo button (the button writes through whichever tab the person has open); use `app.undo`.

## Sidebar

`sidebar.projects` lists the projects in the sidebar (path, name, `folder missing`; on this computer also `pinned` and the project's own name). `sidebar.add_project` (`path`, absolute) lists a folder, as opening it does. `sidebar.remove_project` with `path` or `paths` (paths exactly as listed) does what the project menu's Delete does without its "also delete saved sessions" box ticked: the project leaves the list, no folder and no session is touched, every window, paired view and phone page updates at once, and the person brings a folder back by opening it again. A path the list does not hold is reported and left alone. To delete a project's saved sessions use `sessions.delete` on each. Use it to clear leftover test folders instead of asking the user to click.

Arranging is this computer's own sidebar (a session on a paired host is refused): `sidebar.pin_project` and `sidebar.pin_session` (`pinned` true or false), `sidebar.order_projects` (`paths`, top first), `sidebar.rename_project` (`name`, empty clears), `sidebar.archive_sessions` (`sessionPaths`, `archived`; no file is touched). Paths must be listed by `sidebar.projects` or `sessions.saved`. The window applies each as the menu would, so you see the result there, not in the answer.

`ui.open_system_privacy` (`pane`: accessibility, screen_recording, input_monitoring, automation, full_disk_access, files_and_folders, microphone, camera) only opens that macOS Privacy & Security pane; the person flips the switch, which you cannot. `updates.download` fetches the update `updates.status` says is available; `updates.apply` still installs it.

## Session links

`sessions.link` attaches a link to a session (`add`: a pull request, an issue or any https page), detaches one (`remove`) and answers the session's links; `session` (a path from `sessions.saved`) defaults to your own session. Attach the pull request you opened and the issue you work on, so the person sees them on the session's sidebar row and the next agent finds the session. `sessions.saved` shows each session's links, and with `link` (a pull request or issue URL, `owner/repo#n`, or a page URL) lists only the sessions linked to it.

## Sign-in

`accounts.github_sign_in` and `accounts.provider_sign_in` only start the existing flow. The user finishes it in the window; you never see a credential. Check `accounts.github_status` afterwards.

## MCP servers and skills

Use Momo’s native MCP and Skills Hubs on every backend. Never run the omp CLI, write under `.omp/` or change a backend’s configuration to manage either one. If Momo refuses a change, report the refusal.

1. Discover MCP actions with `momo_app_list` and `query=mcp`. In `momo_app`, set `action` to the action ID below and pass its fields in `args`. Start with `extensions.mcp_servers` to check existing connections.
2. Use `extensions.install_mcp` with `name` and `scope` (`user` for all projects, `project` for this project). For `transport=http` or `sse` supply `url`. For `stdio` supply `command` and an optional `args` array. Never include secrets. For a preset use `extensions.mcp_catalog` then `extensions.mcp_install_preset`. To import one listed external definition, use `extensions.mcp_use` with its `name`.
3. If sign-in is needed, start `extensions.mcp_sign_in` with `name`. Let the user finish in the browser. Check again when they return.
4. Test with `{"action":"extensions.mcp_manage","args":{"name":"docs","action":"test"}}`. The same action accepts `enable`, `disable` and `remove`. Include the server’s `scope` for removal. Allowed sessions pick up changes by their next turn.

For skills, use `momo_skill` with `action=list`, then `view` with the name and scope. Use `scope=project` for `.momo/skills/`, `bot` for a bot’s `skills/` or `global` for `~/.momo/skills/` when requested. Create with `action=create`, a lowercase hyphenated `name`, a one-line `description` and Markdown `body`. Append verified fixes with `patch`, passing the current `version`, `reason` and `workaround`. For a replacement, `scan` the source and review it before `install` with its digest and the current version.

## Habits

- Change one thing, say what you changed, and leave the rest.
- Do not change a setting to make your own task easier (approvals, models, limits) unless the user asked for that.
- A toast and a card are for the user: never claim they approved something they did not.

## Autopilot

`autopilot.start`, `autopilot.status` and `autopilot.stop` are `momo_autopilot` itself: its confirmation card (none under full control; with it off always for ship release or the default branch, and for commit and push on another branch only when the manage switch is off) and its folder rules apply, and the app actions have no other route to Autopilot. See skill://momo/references/autopilot.md.
