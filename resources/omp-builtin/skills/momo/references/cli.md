# The `momo` CLI

People, scripts and `task` subagents (which have no host tools) can use the CLI from any shell while Momo is running. Unlike the session tools, CLI `open` and `send` have no opener or sender session. `momo help` lists the commands; `momo help <command>` lists its flags. Parts adapted from the Orca CLI guide (MIT, Copyright (c) 2026 Lovecast Inc.).

Commands: `sessions`, `open`, `send`, `wait`, `state`, `result`, `read`, `answer`, `stop`, `show`, `notify`, `compare`, `merge`, `report`, `schedule`, `autopilot`, `bot`, `item`, `app list`, `app <action> [json]`, `call <tool> [json]` (any tool, raw args), `events` (one line per event until interrupted), `worktree ps` and `worktree show` (checkouts across computers, read-only), `skills list`, `skills get` and `agent-context` (all three answer without a running Momo).

## Start here

- Use the CLI when Momo's state is what matters (its sessions, bots, items, schedules); plain shell tools otherwise.
- It reaches the Momo running on this computer; `--socket PATH` (or `MOMO_SOCKET`) names another control socket. If `momo` is missing or exits 3, say so; never inspect Momo's source to work around it, and never start or restart the app to retry.
- Prefer `--json` for calls an agent reads: it prints the raw result (`{"ok":false,"error":{...}}` on failure) instead of the tool's text.
- `--caller NAME` (or `MOMO_CALLER`) labels the outside caller; it does not authenticate a session.
- Unsure of a command or flag? `momo agent-context --json` lists every command, flag, positional and scope from the parser itself (plus the running app's actions and devices when it answers); `momo skills get momo --reference cli` prints this guide. Neither needs Momo running.
- With `--json`, a refusal reads `{"ok":false,"error":{"code","message","reason","nextSteps":[{"argv","why"}]}}`: every failure has this one shape, `reason` tells `app_not_running`, `control_off`, `socket_denied`, `unknown_command`, `bad_arguments`, `agent_blocked`, `ambiguous_selector` and the input refusals (`input_too_large` over 1 MiB, `unreadable_input`, `not_text`, `empty_input`, `bad_stdin_json`) apart, and `argv` is the next command to run as is. An input is refused before anything reaches Momo.

## Hand off or supervise

A handoff gives the work away: `momo open - --folder F --worktree < brief.md` (or `--device D` for a paired computer the user named), report the session it opened, and stop; do not wait for it. Work you need back is supervised: open it with the session tools (skill://momo/references/coordinator.md) so its reports come to you.

## Messages and waiting

- A message argument of `-` reads stdin: `echo "..." | momo open -`. Long text goes in a file through stdin; a shell here-document can hang the shell.
- In PowerShell (or any shell that mangles quotes), pass the file itself: `momo open --prompt-file brief.md --folder F`, `momo send SESSION --text-file reply.md`, `momo report done --text-file summary.md`, `momo item comment ID --text-file note.md`, `momo notify TITLE --body-file body.md`. The file is read as UTF-8 (UTF-16 with its byte-order mark too) with CRLF as LF, the same on macOS and Windows; `-` reads stdin. A file flag and the literal text it replaces exclude each other.
- `momo send <session> "..." --wait` sends and returns when the turn ended; `momo wait <session> --until idle|blocked|done|any [--timeout SECONDS]` waits without sending.
- `agent_blocked` means the session waits on the person for an answer or approval. Ask the person first. Never `--force` a message past a person's question without a reason you can state.
- `agent_prompt_stalled`: the session did not start working on the message; check `momo state`.
- A command that failed may still have taken effect: read `momo state SESSION` (or `momo sessions`) before you retry one that changes something, and give a retried send the same `--request-id`.

Exit codes: 0 ok; 1 failed (tool error, `agent_blocked`, `agent_prompt_stalled`, `timeout`, `session_gone`, `events_lost`); 2 usage; 3 Momo not running or refused.

## Checkouts across computers

`momo worktree ps [--since 7d|all] [--device D] [--repo R] [--json]` lists recent checkouts on this computer and the paired ones, newest first. Each row starts with its address, `<computer>:<path>` (`local` or the device id), so the same folder on two computers stays apart; copy it whole into `momo worktree show ADDRESS [--json]`. A path, branch or folder name that matches more than one row is refused with the candidate addresses. The selector is matched among every checkout before `--limit` cuts. A note says when rows were cut (`--limit`) or a device was offline (a partial list), in text and in `--json` (`partial`, `notices`). Both only read; they never open, focus or change a session.
