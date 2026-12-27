# Bot runtime identity

The owning host resolves one **Home** per bot for every viewer. A separate check attributes a
specific host tool call to a live bot chat. The destination tells Momo where to open or deliver
work. Attribution says which run sent it. Neither authorizes a person-only action.

## Home and saved chats

[Home resolution](../../native/momo/crates/agentctl/src/agentctl/service/work/bot_home.rs) runs
on the bot's computer before the client opens a tab. The host records the journal or native resume
handle, even for a conversation with no messages. It can recover registered history, reconcile a
pending session ID with its confirmed ID and retain aliases for a switched chat. The destination
must belong to the correct folder and device. A native resume handle also carries its backend and
account context. An account change can keep visible history while requiring a fresh private thread.

Opening a bot always goes to Home, including requests from older clients to start a new chat.
The host rejects ordinary new tabs and session forks in the bot's folder. Existing records remain
available through saved links. Workers open through the worker protocol and remain in their projects.
Group rooms and Slack threads keep their separate private conversations.

[botChatHome](../../src/renderer/components/bots/bot-view.ts) reads `bot.home` on desktop and paired
clients. The [local projection](../../native/momo/crates/agentctl/src/agentctl/service/work/bots.rs)
can also carry `chatHome`. [Shared bot state](../../native/momo/crates/agentctl/src/agentctl/service/work/bots_share.rs)
omits that field. A chat's title, a folder match and a restored `botChatId` are insufficient evidence
of who sent a tool call. A worker running in a bot's folder does not become a new chat.

## How a dedicated local launch obtains a binding

The following path is specific to a host-issued stock chat. Other adapters retain their own resume
and account checks.

1. The [desktop entrance](../../native/momo/crates/core/src/ipc/tabs/opening.rs) accepts a bot ID
   and a session path. An explicit null resolves Home on the host. The
   [runtime](../../native/momo/crates/agentctl/src/agentctl/runtime/bot_chat.rs) requires a unique
   exact registry ID and checks movement, pause state, tombstones and competing registrations.
   A first launch or a pinned journal can qualify. A pinned file must still contain the expected stock
   session ID and folder. A registered legacy chat can open through ordinary session handling.
2. The [pool](../../native/momo/crates/core/src/pool/windows.rs) serializes competing opens.
   It can attach a viewer to a matching live lane after rechecking ownership. A live ordinary holder
   stays ordinary. A Home request can reuse that conversation without upgrading the holder.
   A sleeping local tab in the same window can be replaced after the host verifies the old owner
   has exited. An occupied file cannot start a second writer.
3. The [sidecar](../../native/momo/crates/agentctl/src/sidecar/bot.rs) takes a grant into its first
   child. Only the initial stock `get_state` can establish the observed pair. A fresh journal must
   have a new absolute path. Reopening must match both the saved path and ID. The
   [lane](../../native/momo/crates/agentctl/src/sidecar/lane.rs) checks the session through the
   bridge before binding. A session change revokes it. A new spawn must establish its own binding.
4. At a [host call](../../native/momo/crates/core/src/pool/desktop_control.rs) the core checks the
   actual lane and spawn. It rechecks private bot metadata before attaching the local session to
   the call. The [control service](../../native/momo/crates/agentctl/src/agentctl/service/mod.rs)
   can then attribute opens, sends and answers after checking the live caller, folder, registered
   session and backend-specific identity. The message body cannot supply these checks.

## What the binding means

| Situation | Consequence |
| --- | --- |
| A tab opens an ordinary saved session or restores a layout | The existing conversation can still receive mail. A saved label cannot issue a grant. |
| A fresh dedicated chat opens, or the host reopens an eligible pinned journal | The verified spawn can receive attribution for its own calls. |
| A viewer joins a running chat | The running host remains responsible for identity. The viewer cannot issue a grant. |
| A worker asks a question | [Routing](../../native/momo/crates/agentctl/src/agentctl/service/route.rs) checks the originating dispatch, registered bot and open request. Attribution of the response has its own checks. |
| A bot or worker encounters a Momo confirmation | [Person-only confirmation rules](bot-confirmation-cards.md) still apply. |

See the [launch and recovery tests](../../native/momo/crates/agentctl/src/agentctl/runtime/bot_chat/tests.rs),
[viewer tests](../../src/renderer/components/bots/bot-view.test.ts) and
[question routing tests](../../native/momo/crates/agentctl/src/agentctl/service/route_tests.rs).
These checks distinguish calls within Momo's interfaces. The
[same-user threat model](../../.momo/rules/multi-viewer-web.md#threat-model) still applies.
