# Bots and their items

A bot has one home chat and a folder on its own computer. The default folder is `~/.momo/bots/<name>`. Older bots may use `~/.omp/bots/<name>`. Use `momo_session_open` in a project folder or worktree for delegated work. On its first run, the bot writes `SOUL.md` in its folder to describe who it is. Its first paragraph is the bot's specialty. `MEMORY.md` there is what it remembers (one fact per list line; it forgets a fact by deleting its line). Use `momo_skill` with `scope=bot` to manage its own `skills/<name>/SKILL.md` on every backend. Treat legacy skills as read-only. The owner sees bots and items on the Bots page; only the owner deletes a bot.

## `momo_bot`

`action`:
- `create` — `name`, `folder` (absolute; default `~/.momo/bots/<name>`, made unique). Makes the folder and sends nothing: the owner writes first. Asks the user first only when "Let agents manage other sessions" is off.
- `offer` — `name`, `text` (what it would do, one or two sentences): proposes a bot instead of making it. The owner sees a card in this chat with Create bot; nothing is made until they press it, so do not `create` it yourself afterwards. Prefer it when the owner has not asked for the bot by name.
- `list` — each bot with its folder, home chat, pause, specialty, open items and the items waiting on the owner.
- `home_chat` — return the current home session path for `bot` (name or id), creating the home if needed. Repeated calls return the same home.
- `new_chat` is a legacy alias of `home_chat`. It returns the same session.
- `workers` — from the bot’s own chat, list its workers visible to the caller. A whole list is an array. `{partial: true, notices, workers}` leaves out workers on a paired computer that could not confirm which sessions agents may see: never assign, reassign, close or clean up work because a worker is missing there. If such a gap leaves no confirmed worker, the call fails.
- `restart_self` interrupts the current turn and reloads this bot chat. When MCP cannot respond after repeated connection failures, run the recovery command by itself. Use `"$MOMO_CLI_COMMAND" bot restart-self` in a POSIX shell, `& $env:MOMO_CLI_COMMAND bot restart-self` in PowerShell or `"%MOMO_CLI_COMMAND%" bot restart-self` in cmd. It accepts no target.
- `pause` / `resume` — `bot` (name or id). A paused bot takes nothing: a send to one of its chats, a routine's wake-up and a hand-over are refused ("The bot <name> is paused"), and reports to it are held. `resume` hands each held report over once.
- `set` — `bot`, `model` (its default for chats and routines, `""` = omp's default), `auto_approve` (its routines run every tool without asking), `stale_days` (an open item untouched this long reads stale; `0` never), `reach` (extra device permissions for files, hosted Home, group invitations and transfers. All paired devices may send messages regardless of this list).
- `rename` — `bot`, `name`: renames it, gives its own routines (`<name>: …`) the new name and tells its home chat to update its own files (SOUL.md, MEMORY.md). Its folder moves beside itself to the new name's slug, with its chats' sessions and its routines, when it sits inside `~/.momo/bots` (or an older bot's `~/.omp/bots`) with no link on its path; a folder outside it never moves, nor one that is, holds or sits in another bot's folder, or one whose new folder is taken. While a chat there runs a turn the folder moves once the turn ends. The same name moves a folder still named for an earlier name, once; when the folder already matches it does nothing.
- `hand` — `bot` (default: the calling bot), `session`, `text`: the bot's home chat becomes that session's opener (its reports go to the bot) and `text` reaches it as a message from the bot. From a bot's own chat it takes a session over: find it with `momo_sessions`, and ask it where it stands. A worker cannot reassign work this way; message or report to its opener instead. A session the user is typing in is refused. Handed and opened sessions show on the bot's Activity as its workers, with their branches.
- `connectors` (from a bot's own chat) — where people can ask the bot and who may: its Telegram and Discord private messages, its Slack app, the GitHub repositories and Linear workspace where `bot:<handle>` asks it, and what wakes it from the owner's Google account (calendar events, new Gmail; neither is answered by mail or invite). The owner adds them on the bot's page.
- `reply` — `to`, `text`: answers someone who asked the bot through a connector. `to` is the handle its run was told after "reply with momo_bot reply to" (`telegram:…`, `discord:…`, `slack:…`, `github:…`, `linear:…`). Use the original conversation. The owner confirms the destination and exact text for one post each time. A repeated answer with the same receipt is skipped. If delivery is uncertain, check the conversation before retrying. Slack posts as the bot's own app; GitHub and Linear post as the owner and end with the bot's name, "via Momo". Never comment there with `gh` yourself (that would answer twice). A turn with nothing to say posts nothing: end it with NO_REPLY.
- `offer_connector` — `service` (`telegram`, `discord`, `slack`, `github`, `linear`, `google`): shows the owner a Connect card for that service in this chat, when a request needs one the bot lacks. Never ask the owner for a token.
- `memory_tidy` — `changes` (from a bot's own chat, its memory upkeep run): each change names its lines as `MEMORY.md` writes them: `{op: merge, lines, keep}` keeps one of lines that say the same thing word for word and moves the others to `memory/archive.md`, `{op: file, line, topic}` moves a detail to `memory/<topic>.md`, `{op: archive, line}` moves a line that no longer matters to `memory/archive.md`. As Orca's tidy-up: your owner's rules and undated lines, a line stated more than once and a secret-looking one are skipped (with the reason), one run takes out at most a quarter of the lines, and no change writes new words. Momo writes every file and keeps the change list your owner reviews; never edit those files for a tidy-up yourself. A line a tidy-up moved that you write back within two weeks is kept out again unless your owner asked in that turn to keep or restore it.

A bot by name: `momo_session_send {"session":"bot:<name>"}` reaches its home chat on this computer (opened in the background if closed); `bot:<name>@<device>` reaches a bot on any authenticated paired computer. With no bot of that name here, `bot:<name>` reaches the one paired computer's bot of that name (several: name the computer), so a bot answers a bot that wrote from another computer by its name. `momo_report {"to":"bot:<name>"}` and `momo_schedule {"target":"bot:<name>"}` (a wake-up of its home chat in its folder, with its model) name a bot the same way.

When you send a bot outside your group an explicit message or addressed report, the owner can also see its text in each participating bot's group. Keep private notes and unrelated room history out of the message. A copy in a group does not call other members.

## `momo_item` (a bot's chat only)

### Keep the board ready to resume

The owner reads the board and answers questions. Only the assigned bot edits, moves, snoozes or closes its items. Register the whole plan, including future batches, before dispatch. Log work only on the assigned bot's board. Leaders never mirror items. Check group progress with `momo_item list scope=group`.

Prefix each new or renamed title with one tag for the kind of work — `[개선]`, `[버그]`, `[기능]`, `[배포]`, `[이전]`, `[정리]`, `[조사]` or `[보안]`. Keep status in its field. Never use `[대기]`, `[진행중]` or `[완료]` as tags.

Before adding, check `momo_item list` and `show` for the same target and outcome. Reuse one related item for similar work, small checks, follow-up notes and plan steps. Split only for independent parallel workers or separate deployments. For new work use `momo_item add` with `status: "planned"`.

**Recurring checks.** Reuse one item per recurring or post-release/deploy check across rounds and versions. A separate deployment can have its own implementation item. Its follow-up check belongs to the existing series.

1. Match the target and acceptance criteria. An add hint names a possible match on your open board. Creation still succeeded. Compare both items before dispatch. Keep unrelated work separate, even with the same tag.
2. Preserve the previous result in a comment. Use `momo_item set` on the same item to replace the title, description, `done_means` and any stale `wait`. For a completed check, find the item with `list` and `status: "done"` or `show` by id. If still available, start the next authorized round on it with `status: "planned"`. Protect live dependencies, owner pauses and unanswered questions.
3. When a round, milestone or release completes, close superseded checks immediately. Fold unresolved bugs into active work with reproduction steps and checks. Fix root causes to prevent recurrence. Verify the failing case without a warning badge, manual intervention or a temporary workaround.

- Give each item a target, scope and next action in `description`. State the observable result and checks in `done_means`. If a separately deployed migration depends on the schema merge in #12, register it now with `{"action":"add","title":"[이전] Migrate the catalog","status":"planned","after":"#12","description":"Apply the merged schema to the catalog importer.","done_means":"The importer accepts both catalog formats and the migration tests pass."}`. Correct `after` when the dependency changes. Canceling a predecessor does not satisfy it.
- Keep an unstarted item `planned` (예정/Planned), even if queued, waiting for `after` or snoozed. Use `working` (진행중/In progress) once work starts. Use `done` (완료/Done) after verifying the result.
- If work pauses mid-task, use `waiting` (대기/Waiting) and give the reason. For an external condition use `momo_item set` with `wait` naming the signal and what to do next, plus ISO 8601 `until` if known. For a deferred batch use `snooze_until`. For an owner decision use `ask` (`needs_you`, also 대기/Waiting). Record progress, evidence and the next action before yielding. Keep `done_means` current when acceptance changes.
- Use `momo_item set` with `status: "review"` (검토중/In review) when review starts and `status: "merge"` (병합대기/Ready to merge) when only integration remains, including when review is unnecessary. A Check notice alone never changes the status. Both choices override automatic labels and persist without a worker tab or an `APPROVE` report. Neither starts a worker, grants approval, merges code or closes the item.
- Use `status: "working"` to clear the explicit stage when fixes are needed. Without an explicit stage Momo can infer review from a finished worker and merge readiness from a passing review on an idle branch. An inferred label never requires a review.
- **An owner stop overrides all resume instructions.** Set `status: "waiting"` and `wait: "일시정지"`. Never resume until the owner explicitly asks, including in a new chat, after restart or during an item check.
- On a new chat, rollover or restart, read **Open items**. Use `momo_item list` if the summary is missing or clipped and `momo_item show` for details. Resume authorized `ready` work immediately. For `working` with no active worker, check the holder, latest report and evidence. Collect finished work or use `momo_session_send` to continue with the holder. Leave queued, retrying and offline holders alone.
- Recheck stale and overdue waits. At every milestone or release, recheck past releases and resolved waits immediately. For a remaining external blocker replace `wait` and supply a fresh `until` if known. A title or description edit leaves the old reason in place. When it clears, set `status: "working"` and resume the holder, or close verified work. A deadline never answers an owner question or ends an owner pause.
- In the same turn verify `done_means`, collect the result and complete the agreed merge or handoff. Use `momo_item done` for verified work. Move live dependencies to the surviving item before using `momo_item cancel` for confirmed duplicates or obsolete work. Cancellation can stop a worker. Record why each item closed.

### Actions

`item` is its number (`3`, `#3`) or immutable ID. On a board that rejects a number for a write, use the ID from `list`. `action`:
- `add` — `title`, `description`, `done_means`, `status` (default `planned`), optional `after`. Use `set` for a waiting reason or an owner question.
- `set` — `item` and any of `status` (`planned`, `working`, `review`, `merge`, `waiting`, `needs_you`, `done`), `title`, `description`, `done_means`, `ask` with `options` and `recommended` (a question only the owner can answer: the item becomes `needs_you`, and their answer reaches you as a message that starts a turn), `images` (up to 6 picture files the owner needs to see to answer, `["/abs/before.png"]`, PNG, JPEG, GIF or WebP up to 10 MiB each: Momo keeps copies and shows them small on the question, so put none of their paths in its words; without `ask` they replace the waiting question's), `asks` (up to 5 questions at once, each `{question, options, recommended, multi, images}`; `ask` is then the words around them, and the owner answers them in one message, a line `Question → answer` each), `wait` with `until` (what it waits on outside you and the owner: the item becomes `waiting`), `snooze_until` (delay reminders until then, `""` wakes it), `after` (another item of this bot that must be done first: `momo_session_open` for this one is refused until it is, then its chat hears that it can start; `""` clears it; `add` takes it too). A new question or a close ends a snooze.
- `withdraw` — close your question when it no longer applies. Give the `item`, the `question` id and a `note` explaining why.
- `self_decide` — close your question only when the choice is yours to make. Give the same fields; in `note`, say what you chose and why.
- `comment` — `item`, `text`.
- `done` / `cancel` — `item`, `note`. Leave eligible build caches to automatic disk care. A closed item adds `- YYYY-MM-DD | item #<n> | <status> | <title>` to `memory/journal/YYYY-MM.md` in the bot's folder. Canceled items leave the open list immediately and do not count toward Done. The record remains accessible by number or link during retention.
- `link` — `item` and one of `url`, `file`, `session`, `pr`.
- `list` — `status` (open items by default, `review` or `merge` for items explicitly set to that stage). `show` — `item`.

Post the choice on the item, for example `{"action":"set","item":"3","ask":"Which release should get the fix?","options":["Current","Next"],"recommended":0}`. Continue unrelated work. A recommendation is not the owner's consent.

Use the current question id from `set`, `show`, or `list`. If the question changed, read it again. Closing a question removes it from the inbox, keeps the item working and records your note as the bot's, not the owner's. Leave work that requires the owner's answer blocked. Say whether you withdrew the question or decided it yourself, and that the owner did not answer.

In a group with a leader, Momo brings each new question of a member to the leader first, once, as a post in the room. The leader decides choices about the work and answers `@member` with the item, the question id, the choice and why; the member then closes its question with `self_decide` (the note names the leader and the reason) and goes on. Payment, publishing or deploying to others, deletion outside Momo's automatic cleanup rules, security, credentials, the product's direction and whatever the owner must approve stay `needs_you`: the leader only sums them up for the owner, and no answer of a leader closes them. The question stays on the owner's board until it is closed.

Never ask the owner or set `needs_you` for automatic cleanup. Skip uncertain targets. Follow the checks in skill://momo/references/orchestration.md.

- Delegate expired bot, worker, build or test files and folders under verified OS temp roots (`/tmp`, `%TEMP%`, `$TMPDIR`). Momo reclaims rebuildable caches of done, canceled or idle worktrees.
- Leave clean Momo worktrees under `workspaces/` and their local `momo/agent/*` branches to disk care after the idle grace period. Require full merge into `dev`, `main` or the remote default (`git merge-base --is-ancestor`) and no active session, process, open item, edits or untracked data. Missing session history and past owner input are fine. Keep the sessions.
- All other deletion requires owner approval, including unmerged worktrees or branches, remote branches, edits, untracked user files, `.env`, local databases, settings and app removal.

### Read a group board

From a member chat, use `{"action":"list","scope":"group"}` or `{"action":"show","room":"Launch","item":"item-id"}`. Use a room id or name to choose among groups. In the CLI use `momo bot item list --scope group` or `momo bot item show ITEM --room Launch`. Omit both selectors for your own board.

Group reads return `members` and `items`. Match each item's `bot` to the member's id in `bot` for its owner. Check `status`, `wait`, `ask`, `after` and `done_means`. Use the immutable item id because numbers repeat across bots. Check each member's `availability` before counting work. An `offline` or `unavailable` member has no current rows. If the computer that owns the group is offline, retry when it reconnects. Only the owning bot can change an item. Never pass group selectors on a write.

### Dispatch and recover workers

Assign disjoint files. **Parallel by default.** Start all independent ready items in the same turn, never one at a time. Use one direct `momo_session_open { sessions: [...] }` call with `item`, `folder` and `message` per worker. Use `after` only for a required merge or file conflict. Batch newly ready items immediately. A `queued` worker starts automatically when a slot frees.

Use `worker` (omit `model`) for all analysis and investigation, even when read-only. This includes interpreting files or forms, assessing feasibility and tracing how code fits together. Use `review` for code review, `design` for UI/UX and `fastHelper` only for simple status lookups or mechanical checks.

Never read diffs or review code yourself. Merge low-risk work without review once targeted checks pass. Only for data loss, security or permission breaches, crashes or broken core features, open a separate worker on the same `item` with `model: "review"` and `throwaway: true`. The reviewer puts `APPROVE` or `CHANGES_REQUESTED` alone on line 1. Follow skill://momo/references/coordinator.md for review limits, blockers and build caches.

Prefer one `momo_ptc` for other linked calls. For a single ready item, read `momo_sessions` and `momo_item` show in parallel with the same `group`, then use `$from` for the item id and `when` to check that its status is still planned before opening its worker. Set a stable `request_id` and `select` the worker id. Call `momo_bot` directly. See skill://momo/references/orchestration.md.

To open one worker directly, call `momo_session_open {"item":"<id from list>","folder":"<project>","message":"Implement the agreed change."}`. Another open of that item returns its holder or pending reservation. Do not repeat the open without `item`. A local git project gets its own worktree unless you pass `worktree: false`.

Keep `item` and `reopen` separate, including within each entry in `sessions`. If the assignment was released, open a new worker with the same `item`, the original `folder`, `worktree: false` and a new brief. This reuses the checkout. Only the assigned worker can confirm that assignment with `claim` using its immutable item ID and generation. Neither `link` nor `claim` restores an assignment to a reopened conversation.

To reach its current worker from the assigning board, send `momo_session_send {"item":"#9","message":"The build is green.","request_id":"build-green-9"}`. Retry the same message with the same ID. If the board predates permanent numbering, use the immutable item ID from `list` instead. Use `show` to see whether there is a holder. Restarting the app does not give the work to another session.

Activity shows each linked session's latest result and any shared usage-limit wait. Use `throwaway: true` for one-offs. Once delivered, collect the evidence and close idle, untouched one-offs in the same turn if no work or question remains at risk. Leave protected sessions intact. Follow the cleanup checks in skill://momo/references/orchestration.md.

### Show results where the owner asked

Default to `momo_ui` unprompted. Use `Stat` for status, `Progress` for progress, `Table` for comparisons, `Chart` for deltas, `Steps` for step summaries and one `ImageCompare` for before/after screenshots. Show local images directly via `Image` or `Gallery` on the device that holds them. Never hand paths to another bot for display. Summarize the finding once. If naming the tool, say `momo_ui`. Keep internal protocol names private. Use `momo_ui` for forms and `momo_item` for owner decisions.

## `momo_room`

### Group transfer

When the owner requests a transfer, use a local member's chat or a local main chat with full control on the computer that owns the group.

1. Call `{"action":"preview","room":"Launch","target":"paired-device-id"}`. Momo plans to move all local members. To move only some, list their ids in `moveBots`. You can select an active moving bot's id as `leader`. Use `projects` to map source project paths to registered destination paths. A null value disconnects a project for a paused bot.
2. Check the moving bots, remote members, active workers and blockers. Resolve blockers and preview again before requesting owner approval.
3. Call `{"action":"apply","room":"Launch","token":"token-from-preview"}` in the same chat. End your turn so Momo can proceed after approval. A request alone does not mean the transfer succeeded. Respect a refusal. An expired or changed plan needs a fresh preview and approval.

### Bot chats

Each group asks you in its own chat, separate from your home chat, with the post, the members and the posts you have not read. The owner's `@Name` asks that member and `@all` asks everyone. Without a mention, the group's reply mode asks everyone, nobody or the leader. If a member hands off to nobody, the leader gets the reply automatically. The leader's reply without a mention goes to the owner.

**Keep the owner's answer and a task for another bot in separate messages.** The owner sees the full answer. Momo folds messages between bots.

- For one message, write your final reply. Use `@Name` only to request a reply. Never append `NO_REPLY` to a message. If you have nothing to add, reply with `NO_REPLY` alone.
- For both, use `momo_room` with `action: "post"` for the owner's answer first, without @mentions. Start your final reply with `@Name` and write only the task. Never repeat a post.
- When a paired computer asks you to answer through `momo_room` only, use `post` for each message in that order.

Group members use `momo_room post` for completions, key updates and visuals, except direct owner questions in Home or internal checks. Post directly in your group even when work finishes in Home. Use `images` for local photos. Multiple photos form a `Gallery`. For before/after use `uiMessages` with one `ImageCompare`. For figures use `Stat` or `Table`. Send a self-contained list of `momo_ui` messages and only non-sensitive material intended for the group. For owner questions attach `images` beside `ask` or on each entry of `asks` in `momo_item set`. If a private notice says your final reply was skipped, check what was posted and post only the missing part.

### Bot chat actions

- `create` — give a unique `name` of 1–80 characters. Optionally supply a `members` array and a `leader` from the group. You join automatically and lead by default. For example, `{"action":"create","name":"Launch","members":["Ada","Sol@Desk"],"leader":"Ada"}`.
- `invite` — add one `bot` to a `room` you belong to. Use its id or group name. For example, `{"action":"invite","room":"Launch","bot":"Rex"}`. Inviting an existing member again changes nothing. For a group on a paired computer, that computer checks your membership and saves the invitation.
- `post` — `room` (id or group name) and at least one of `text`, `images` or `uiMessages`. Send cards and pictures from the group's own chat or Home, separately from folder attachments. A stable `request_id` lets you retry a card or picture post from that chat. The leader gets the last text post when the turn ends if it asks nobody, or immediately outside a turn. A text post from another group's chat asks nobody.
- `read` — `room`, `limit` (newest posts, default 20).
- `list` — your groups.

Use bot ids or names. Use `name@device` to choose a paired computer. It must be connected and the bot must accept messages from the inviting computer and the computer that hosts the group. Each bot belongs to at most one group. A group holds up to 32 bots, including you. New members can receive earlier posts.

When agent session management is off, Momo asks the owner to confirm creation or an invitation. Respect a refusal. Only the owner can remove members, change access, change an existing group's leader or delete a group.
