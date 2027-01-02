# The `momo` CLI

People, scripts and `task` subagents (which have no host tools) can use the CLI from any shell while Momo is running. Unlike the session tools, CLI `open` and `send` have no opener or sender session. `momo help` lists the commands; `momo help <command>` lists its flags. Parts adapted from the Orca CLI guide (MIT, Copyright (c) 2026 Lovecast Inc.).

Commands: `device list` (paired computers and connection status), `repo list` (registered projects on this computer, or on a paired computer with `--on DEVICE`), `sessions`, `open`, `send`, `wait`, `state`, `result`, `read`, `answer`, `stop`, `show`, `compare`, `merge`, `report`, `schedule`, `bot` (`bot list --on DEVICE` lists bots on a connected paired computer by device name or ID), `item`, `mcp`, `app list`, `app <action> [json]`, `call <tool> [json]` (any tool, raw args), `events` (one line per event until interrupted), `request show` (what a `--request-id` did), `terminal list`, `terminal read` and `terminal wait` (this computer's terminals, read-only), `worktree ps` and `worktree show` (checkouts across computers, read-only), `skills list`, `skills get` and `agent-context` (all three answer without a running Momo).

## Start here

- Use the CLI for discovery and outside callers. In bot chats coordinate through `momo_item` and `momo_session_open` so the board owns the assignment. See skill://momo/references/bots.md.
- It reaches the Momo running on this computer; `--socket PATH` (or `MOMO_SOCKET`) names another control socket. If `momo` is missing or exits 3, say so; never inspect Momo's source to work around it, and never start or restart the app to retry.
- Prefer `--json` for calls an agent reads: it prints the raw result (`{"ok":false,"error":{...}}` on failure) instead of the tool's text.
- `--caller NAME` (or `MOMO_CALLER`) labels the outside caller; it does not authenticate a session.
- Unsure of a command or flag? `momo agent-context --json` lists every command, flag, positional and scope from the parser itself (plus the running app's actions and devices when it answers); `momo skills get momo --reference cli` prints this guide. Neither needs Momo running.
- With `--json`, a refusal reads `{"ok":false,"error":{"code","message","reason","nextSteps":[{"argv","why"}]}}`: every failure has this one shape, `reason` tells `app_not_running`, `control_off`, `socket_denied`, `unknown_command`, `bad_arguments`, `agent_blocked`, `ambiguous_selector` and the input refusals (`input_too_large` over 1 MiB, `unreadable_input`, `not_text`, `empty_input`, `bad_stdin_json`) apart, and `argv` is the next command to run as is. An input is refused before anything reaches Momo.
- `momo check affected [BASE] [--run] [--dependents] [--json]` works without Momo running: the test commands this checkout's changes since BASE (default: the closest integration branch) reach. What it leaves out is named in its answer.

## Native MCP and skills

In a Momo chat, use `momo mcp list`, then `momo mcp add NAME --url URL` or `momo mcp add NAME --command COMMAND --args '["arg"]'`. Add `--scope project` for a project server. Verify with `momo mcp test NAME`. Use `momo mcp sign-in NAME` when needed and let the user complete it. Never include credentials. `momo mcp` with no subcommand starts the stdio bridge.

`momo skills list` and `momo skills get NAME` read built-in skills. Use the chat’s `momo_skill` tool for your own skills. Use only Momo for both MCP and skills. Never write to `.omp/` or run a backend CLI to manage them. See skill://momo/references/app-control.md.

## Hand off or supervise

A handoff gives the work away: `momo open - --folder F --worktree < brief.md` (or `--device D` for a paired computer the user named), report the session it opened, and stop; do not wait for it. Work you need back is supervised: open it with the session tools (skill://momo/references/coordinator.md) so its reports come to you.

## Messages and waiting

- A message argument of `-` reads stdin: `echo "..." | momo open -`. Long text goes in a file through stdin; a shell here-document can hang the shell.
- In PowerShell (or any shell that mangles quotes), pass the file itself: `momo open --prompt-file brief.md --folder F`, `momo send SESSION --text-file reply.md`, `momo report done --text-file summary.md`, `momo item comment ID --text-file note.md`. The file is read as UTF-8 (UTF-16 with its byte-order mark too) with CRLF as LF, the same on macOS and Windows; `-` reads stdin. A file flag and the literal text it replaces exclude each other.
- `momo send <session> "..." --wait` sends and returns when the turn ended; `momo wait <session> --until idle|blocked|done|any [--timeout SECONDS]` waits without sending.
- `agent_blocked` means the session waits on the person for an answer or approval. Ask the person first. Never `--force` a message past a person's question without a reason you can state.
- `agent_prompt_stalled`: the session did not start working on the message; check `momo state`.
- A command that failed may still have taken effect: read `momo state SESSION` (or `momo sessions`) before you retry one that changes something, and give a retried send the same `--request-id`.

## Retrying safely

- `momo open ... --request-id ID` and `momo send SESSION "..." --request-id ID` (alias `--retry-request ID`) run at most once per id: the same id with the same message (and target) answers the first receipt again, exactly as it was, with `replayed: true`, and does nothing twice (a replayed `send --wait` waits again without sending); a different message under it is refused with `request_conflict`, also while the first still runs. An empty id is refused. Pick a fresh id for each new request; a retry after a timeout or a dropped connection (`reason` `disconnected`, which is no exit and no timeout) keeps the id.
- `momo request show ID [--json]` says what it did: `completed` (with its receipt), `in_progress`, `failed` (it never runs again under that id: use a new one), or `expired`; an id Momo never saw is `request_unknown`. Ids belong to the `--caller` name that sent them and are kept a day; of a session now hidden from agents nothing is shown (its target, receipt and failure are withheld). If Momo cannot read or write its request journal, nothing runs under an id (`request_journal_unavailable`).

## Following output

- `momo read SESSION --cursor 0 --json` (alias `--after`) reads a transcript forward; pass each answer's `nextCursor` to the next call and every message comes once. `--cursor end` starts from now. `rolledOver` says messages were skipped (out of reach, or the cursor is another session's); the same session read from its saved file after its tab let go (`released`, `sourceChanged`) goes on with nothing twice, and a tab that switched sessions reads the new one from its start (`sessionSwitched`). `continuityUnverified` means where to go on could not be told (repeated messages, or history a compaction collapsed), so it started at the newest page: messages before it may be unread. `state`, `stopReason` and `exitReason` say how the session stands; `disconnected` means only the link to its device dropped (nothing was read; read again with the same cursor), never an exit. `--before` pages back instead; the two never go together.
- `momo terminal list [--session S] [--json]` lists this computer's terminals of the sessions you can see, each with its `cursor`. `momo terminal read ID [--cursor N] [--lines N] [--incarnation INC] [--json]` reads one: without `--cursor` its last lines, with it the lines from there; pass `nextCursor` on. `rolledOver` means output before it left the scrollback. `momo terminal wait ID --for exit [--incarnation INC] [--timeout SECONDS]` returns its exit code once it exits; a timeout (`timeout`), a closed terminal (`terminal_closed`), a restarted shell (`terminal_restarted`: pass the `incarnation` a list gave to keep to one run), a shell that never started (`terminal_failed`) and a dropped connection (`disconnected`) are each their own refusal, never an exit. With the control tools off, nothing is listed (`control_off`). Only `--device local` works; nothing here writes to, starts or closes a terminal.

Exit codes: 0 ok; 1 failed (tool error, `agent_blocked`, `agent_prompt_stalled`, `timeout`, `session_gone`, `events_lost`, `request_conflict`, `terminal_closed`, `terminal_restarted`, `terminal_failed`); 2 usage; 3 Momo not running or refused.

## Checkouts across computers

`momo worktree ps [--since 7d|all] [--device D] [--repo R] [--json]` lists recent checkouts on this computer and the paired ones, newest first. Each row starts with its address, `<computer>:<path>` (`local` or the device id), so the same folder on two computers stays apart; copy it whole into `momo worktree show ADDRESS [--json]`. A path, branch or folder name that matches more than one row is refused with the candidate addresses. The selector is matched among every checkout before `--limit` cuts. A note says when rows were cut (`--limit`) or a device was offline (a partial list), in text and in `--json` (`partial`, `notices`). Both only read; they never open, focus or change a session.
